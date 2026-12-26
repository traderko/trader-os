//! 💹 웹 화면 계산 (웹어셈블리) - web_ui/index.html 이 못 불러오면 같은 계산을 JS 로 함 (답이 같게 시험으로 맞춤)
//!   simulate  - 💹 복리 계산기 (ccRun · services/compound.py 와 같음)
//!   bm_run    - 🧪 백테스트 자금 관리 (bmCalc)
//!   tl_run    - 📈 자동 추세선 (tvAutoTL - 실시간 차트 · 일지 그림)
//!   buf(n)    - 입력을 쓸 f64 n 칸 (bm_run · tl_run 이 읽음) · out_ptr - 결과 (f64 배열)
//!
//! 💹 복리 계산기
//! 주기마다: 수익률 r (고정, 또는 변동성 반영이면 평균 r · 표준편차 vol 로 랜덤)
//!   → 변동성 반영일 때 손실이 손절 기준보다 크면 자름 (⛔)
//!   → 잔고 × r 만큼 늘거나 줄고 → 이익이면 그 n% 인출 (💸) → 추가 입금
//!
//! JS 쪽 사용 (메모리에서 f64 배열을 읽음):
//!   const n = simulate(원금, 추가입금, 수익률%, 변동성%, 손절%, 인출%, 기간, 씨앗);
//!   const v = new Float64Array(memory.buffer, out_ptr(), 5 + n * 7);
//!   v[0..5] = 최종 잔고 · 납입원금 · 인출 합 · 손절 횟수 · 최대 낙폭(음수 비율)
//!   그 뒤 줄마다 7칸: 주기 · 구간 수익(인출 뺀) · 누적 손익 · 잔고 · 손절(1/0) · 인출 · 그때까지 납입원금

use std::cell::RefCell;

thread_local! {
    static OUT: RefCell<Vec<f64>> = RefCell::new(Vec::new());
    static IN: RefCell<Vec<f64>> = RefCell::new(Vec::new());
}

/// 입력 칸 n 개를 만들고 시작 주소를 줌 - JS 는 이걸 부른 뒤에 Float64Array 를 만들어 씀 (메모리가 늘면 예전 배열은 못 씀)
#[no_mangle]
pub extern "C" fn buf(len: u32) -> *mut f64 {
    IN.with(|b| {
        let mut b = b.borrow_mut();
        b.clear();
        b.resize(len.min(4_000_000) as usize, 0.0);
        b.as_mut_ptr()
    })
}

fn set_out(v: Vec<f64>) -> u32 {
    let n = v.len() as u32;
    OUT.with(|o| *o.borrow_mut() = v);
    n
}

/// JS Math.round (반은 위로)
fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

// ══ 🧪 백테스트 자금 관리 (index.html bmCalc 의 계산 부분) ══
//   입력: [0..10) 시작 증거금 · 자동(1/0) · 골드 랏 · 나스닥 랏 · 증액 단위 · 1:2:3(1/0) · 골드 최대 랏 · 나스닥 최대 랏 · 손절 한도% · 한도 시작 증거금
//         [10..20) 종목 0(골드) · 1(나스닥) 마다 cs · 구간 수 n · 손절 칸 sl · 간격 g · 최소 랏 min
//         [20] 거래 수 T · [21] 사건 수 E · 그 뒤 거래마다 [종목, 방향 ±1, 청산가, 체결 수 k, 체결가 k 개] · 그 뒤 사건마다 [0 진입 / 1 청산, 거래 번호]
//         (사건 순서 = 시각 순 - JS 가 정렬해서 줌)
//   결과: [최종 증거금, 가장 낮을 때, 최대 낙폭(비율), 깡통 난 사건 번호(-1), 끝난 거래 수, 최대 랏에 묶인 수, 손절 한도에 묶인 수, 거래마다 랏 T 개(NaN = 진입 전)]
#[no_mangle]
pub extern "C" fn bm_run() -> u32 {
    let a = IN.with(|b| b.borrow().clone());
    set_out(bm(&a).unwrap_or_default())
}

pub fn bm(a: &[f64]) -> Option<Vec<f64>> {
    let g = |i: usize| a.get(i).copied();
    let (bal0, auto, lg, ln, step, inc, xg, xn, rk, rf) = (g(0)?, g(1)? > 0.5, g(2)?, g(3)?, g(4)?, g(5)? > 0.5, g(6)?, g(7)?, g(8)?, g(9)?);
    let sym = |s: usize, k: usize| a[10 + s * 5 + k];
    let (t_n, e_n) = (g(20)? as usize, g(21)? as usize);
    let w = |j: usize| if inc { (j + 1) as f64 } else { 1.0 };
    // 거래
    struct Tr { s: usize, sd: f64, x: f64, f0: usize, k: usize }
    let mut tr = Vec::with_capacity(t_n);
    let mut p = 22;
    for _ in 0..t_n {
        let (s, sd, x, k) = (if g(p)? > 0.5 { 1 } else { 0 }, g(p + 1)?, g(p + 2)?, g(p + 3)? as usize);
        if p + 4 + k > a.len() {
            return None;
        }
        tr.push(Tr { s, sd, x, f0: p + 4, k });
        p += 4 + k;
    }
    let fs_u = |s: usize| {
        let (cs, n, sl, gg) = (sym(s, 0), sym(s, 1) as usize, sym(s, 2), sym(s, 3));
        let mut l = 0.0;
        for j in 0..n {
            l += (sl - gg * j as f64) * w(j);
        }
        l * cs
    };
    let (mut cap_x, mut cap_r) = (0.0, 0.0);
    let mut lot_of = |t: &Tr, bal: f64| -> f64 {
        let b = if t.s == 1 { ln } else { lg };
        let min = sym(t.s, 4);
        if !auto {
            return b;
        }
        let mut lot = b * (bal / step).floor().max(1.0);
        let xm = if t.s == 1 { xn } else { xg };
        if xm > 0.0 && lot > xm {
            lot = xm;
            cap_x += 1.0;
        }
        if rk > 0.0 && bal > rf {
            let mr = (bal * rk / 100.0 / fs_u(t.s) / min).floor() * min;
            if lot > mr {
                lot = min.max(mr);
                cap_r += 1.0;
            }
        }
        js_round(lot * 100.0) / 100.0
    };
    let (mut bal, mut done) = (bal0, 0.0);
    let (mut pk, mut lo, mut ddp, mut dead) = (bal, bal, 0.0f64, -1.0);
    let mut lots = vec![f64::NAN; t_n];
    for e in 0..e_n {
        let (k, i) = (g(p + e * 2)?, g(p + e * 2 + 1)? as usize);
        let Some(t) = tr.get(i) else { continue };
        if k < 0.5 {
            lots[i] = lot_of(t, bal);
            continue;
        }
        if lots[i].is_nan() {
            continue;
        }
        let mut sum = 0.0;
        for j in 0..t.k {
            sum = sum + (t.x - a[t.f0 + j]) * t.sd * w(j);
        }
        bal += sum * lots[i] * sym(t.s, 0);
        done += 1.0;
        pk = if bal > pk { bal } else { pk };
        lo = if bal < lo { bal } else { lo };
        let d = if pk > 0.0 { (bal - pk) / pk } else { 0.0 };
        ddp = if d < ddp { d } else { ddp };
        if bal <= 0.0 {
            dead = e as f64;
            break;
        }
    }
    let mut out = vec![bal, lo, ddp, dead, done, cap_x, cap_r];
    out.extend_from_slice(&lots);
    Some(out)
}

// ══ 📈 자동 추세선 (index.html tvAutoTL - 트레이딩뷰 피벗 추세선과 같은 규칙) ══
//   입력: [L, R, 선 수(한쪽), 돌파 ATR 배수, 봉 수 n, 그 뒤 봉마다 고가 · 저가 · 종가]
//   결과: [선 수 m, 그 뒤 선마다 방향(1 저항 / -1 지지) · i1 · p1 · i2 · p2]
#[no_mangle]
pub extern "C" fn tl_run() -> u32 {
    let a = IN.with(|b| b.borrow().clone());
    set_out(tl(&a).unwrap_or_else(|| vec![0.0]))
}

/// tvRma (ta.rma) - None 은 앞쪽(첫 값 전)에서는 모으던 것을 버리고, 그 뒤에는 0
fn rma(src: &[Option<f64>], len: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; src.len()];
    let mut prev: Option<f64> = None;
    let mut win: std::collections::VecDeque<f64> = std::collections::VecDeque::new();
    for (i, v) in src.iter().enumerate() {
        match prev {
            None => {
                let Some(v) = v.filter(|x| x.is_finite()) else {
                    win.clear();
                    continue;
                };
                win.push_back(v);
                if win.len() > len {
                    win.pop_front();
                }
                if win.len() == len {
                    let mut s = 0.0;
                    for x in &win {
                        s += x;
                    }
                    prev = Some(s / len as f64);
                    out[i] = prev;
                }
            }
            Some(pv) => {
                let nv = v.unwrap_or(0.0) / len as f64 + pv * (1.0 - 1.0 / len as f64);
                prev = Some(nv);
                out[i] = prev;
            }
        }
    }
    out
}

pub fn tl(a: &[f64]) -> Option<Vec<f64>> {
    let (l, r, max, brk, n) = (*a.first()? as usize, *a.get(1)? as usize, *a.get(2)? as usize, *a.get(3)?, *a.get(4)? as usize);
    if a.len() < 5 + n * 3 {
        return None;
    }
    let (h, lw, c) = (|i: usize| a[5 + i * 3], |i: usize| a[5 + i * 3 + 1], |i: usize| a[5 + i * 3 + 2]);
    let jmax = |x: f64, y: f64| if x.is_nan() || y.is_nan() { f64::NAN } else if x > y { x } else { y };
    let tr: Vec<Option<f64>> = (0..n).map(|i| if i == 0 { None } else { Some(jmax(jmax(h(i) - lw(i), (h(i) - c(i - 1)).abs()), (lw(i) - c(i - 1)).abs())) }).collect();
    let atr = rma(&tr, 14);
    let is_ph = |i: usize| {
        let hv = h(i);
        for k in i - l..=i + r {
            if k == i {
                continue;
            }
            if if k < i { h(k) >= hv } else { h(k) > hv } {
                return false;
            }
        }
        true
    };
    let is_pl = |i: usize| {
        let lv = lw(i);
        for k in i - l..=i + r {
            if k == i {
                continue;
            }
            if if k < i { lw(k) <= lv } else { lw(k) < lv } {
                return false;
            }
        }
        true
    };
    // 선: (방향, i1, p1, i2, p2)
    let mut out: Vec<(f64, f64, f64, f64, f64)> = Vec::new();
    let add = |out: &mut Vec<(f64, f64, f64, f64, f64)>, side: f64, a1: (usize, f64), b1: (usize, f64)| {
        out.push((side, a1.0 as f64, a1.1, b1.0 as f64, b1.1));
        if out.iter().filter(|x| x.0 == side).count() > max {
            if let Some(pos) = out.iter().position(|x| x.0 == side) {
                out.remove(pos);
            }
        }
    };
    let (mut ph, mut pl): (Option<(usize, f64)>, Option<(usize, f64)>) = (None, None);
    if n >= 1 {
        let mut j = l + r;
        while j + 1 < n {
            let i = j - r;
            if is_ph(i) {
                let pnew = (i, h(i));
                if let Some(o) = ph {
                    if pnew.1 < o.1 {
                        add(&mut out, 1.0, o, pnew);
                    }
                }
                ph = Some(pnew);
            }
            if is_pl(i) {
                let pnew = (i, lw(i));
                if let Some(o) = pl {
                    if pnew.1 > o.1 {
                        add(&mut out, -1.0, o, pnew);
                    }
                }
                pl = Some(pnew);
            }
            let at = atr[j].filter(|x| *x != 0.0 && !x.is_nan()).unwrap_or(0.0);
            let gap = brk * at;
            let mut k = out.len();
            while k > 0 {
                k -= 1;
                let t = out[k];
                let y = t.2 + (t.4 - t.2) * (j as f64 - t.1) / (t.3 - t.1);
                if (t.0 == 1.0 && c(j) > y + gap) || (t.0 == -1.0 && c(j) < y - gap) {
                    out.remove(k);
                }
            }
            j += 1;
        }
    }
    let mut v = vec![out.len() as f64];
    for t in out {
        v.extend_from_slice(&[t.0, t.1, t.2, t.3, t.4]);
    }
    Some(v)
}

/// 작은 난수 발생기 (xorshift64*) - 씨앗이 같으면 같은 결과
struct Rng(u64);

impl Rng {
    fn next_f64(&mut self) -> f64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        let v = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
        ((v >> 11) as f64) / ((1u64 << 53) as f64)
    }

    /// 표준 정규분포 (박스-뮬러)
    fn gauss(&mut self) -> f64 {
        let mut u = 0.0;
        while u == 0.0 {
            u = self.next_f64();
        }
        let w = self.next_f64();
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * w).cos()
    }
}

/// 계산해서 결과를 안에 담아 두고 줄 수를 돌려줌 (결과는 out_ptr 로 읽음)
#[no_mangle]
pub extern "C" fn simulate(principal: f64, deposit: f64, rate_pct: f64, vol_pct: f64, stop_pct: f64,
                           withdraw_pct: f64, periods: u32, seed: u32) -> u32 {
    let n = periods.clamp(1, 10_000);
    let rate = rate_pct / 100.0;
    let vol = vol_pct.max(0.0) / 100.0;
    let stop = stop_pct.max(0.0) / 100.0;
    let wd = withdraw_pct.clamp(0.0, 100.0) / 100.0;
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ (seed as u64).wrapping_mul(0x1000_0000_1B3) | 1);

    let (mut bal, mut paid, mut ws, mut stops, mut peak, mut mdd) = (principal, principal, 0.0, 0.0, principal, 0.0f64);
    let mut rows: Vec<f64> = Vec::with_capacity(n as usize * 7);
    let mut count = 0u32;
    for i in 1..=n {
        let mut r = if vol > 0.0 { rate + vol * rng.gauss() } else { rate };
        let mut st = 0.0;
        if vol > 0.0 && stop > 0.0 && r < -stop {
            r = -stop;
            st = 1.0;
            stops += 1.0;
        }
        let g = bal * r;
        bal += g;
        let w = if wd > 0.0 && g > 0.0 { g * wd } else { 0.0 };
        bal -= w;
        ws += w;
        bal += deposit;
        paid += deposit;
        if bal < 0.0 {
            bal = 0.0;
        }
        peak = peak.max(bal);
        if peak > 0.0 {
            mdd = mdd.min((bal - peak) / peak);
        }
        rows.extend_from_slice(&[i as f64, g - w, bal + ws - paid, bal, st, w, paid]);
        count += 1;
        if bal <= 0.0 {
            break;
        }
    }
    OUT.with(|o| {
        let mut o = o.borrow_mut();
        o.clear();
        o.extend_from_slice(&[bal, paid, ws, stops, mdd]);
        o.extend_from_slice(&rows);
    });
    count
}

/// simulate 결과가 담긴 곳 (f64 배열의 시작 주소)
#[no_mangle]
pub extern "C" fn out_ptr() -> *const f64 {
    OUT.with(|o| o.borrow().as_ptr())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out() -> Vec<f64> {
        OUT.with(|o| o.borrow().clone())
    }

    #[test]
    fn fixed_rate_is_plain_compound() {
        let n = simulate(1000.0, 0.0, 2.0, 0.0, 10.0, 0.0, 252, 1);
        let v = out();
        assert_eq!(n, 252);
        let want = 1000.0 * 1.02f64.powi(252);
        assert!((v[0] - want).abs() < 1e-6 * want, "{} vs {}", v[0], want);
        assert_eq!(v[1], 1000.0);
    }

    #[test]
    fn deposit_and_withdraw() {
        simulate(1000.0, 100.0, 1.0, 0.0, 10.0, 50.0, 12, 1);
        let v = out();
        // 1달째: 1000 → +10 → 5 인출 → +100 = 1105
        assert!((v[5 + 3] - 1105.0).abs() < 1e-9);
        assert!((v[5 + 5] - 5.0).abs() < 1e-9);
        assert_eq!(v[1], 1000.0 + 100.0 * 12.0);
    }

    #[test]
    fn stop_cuts_losses_and_same_seed_same_path() {
        let a = { simulate(1000.0, 0.0, 0.0, 30.0, 5.0, 0.0, 500, 7); out() };
        let b = { simulate(1000.0, 0.0, 0.0, 30.0, 5.0, 0.0, 500, 7); out() };
        assert_eq!(a, b);
        assert!(a[3] > 0.0, "손절이 한 번은 나야 함");
        for row in a[5..].chunks(7) {
            if row[4] == 1.0 {
                let before = row[3] - row[1];
                assert!(row[1] >= -0.05 * before * (1.0 + 1e-9), "{} {}", row[1], before);
            }
        }
    }

    #[test]
    fn bm_fixed_and_dead() {
        // 골드 0.01랏 매수 1번: 4000 체결 → 4010 청산 = +10 × 0.01 × 100 = +$10
        let mut a = vec![1000.0, 0.0, 0.01, 0.1, 1000.0, 0.0, 0.0, 0.0, 0.0, 0.0, 100.0, 6.0, 55.0, 10.0, 0.01, 1.0, 5.0, 450.0, 100.0, 0.1];
        a.extend_from_slice(&[1.0, 2.0, 0.0, 1.0, 4010.0, 1.0, 4000.0, 0.0, 0.0, 1.0, 0.0]);
        let r = bm(&a).unwrap();
        assert!((r[0] - 1010.0).abs() < 1e-9 && r[3] == -1.0 && r[4] == 1.0 && r[7] == 0.01);
        // 1랏으로 -$2000 → 깡통 (사건 1번째에서)
        a[2] = 1.0;
        a[24] = 3980.0;
        let r = bm(&a).unwrap();
        assert!(r[0] < 0.0 && r[3] == 1.0);
    }

    #[test]
    fn tl_same_as_js() {
        // index.html tvAutoTLJs 로 구한 답과 같아야 함 (무작위 봉 30개)
        let a = vec![5.0, 5.0, 2.0, 0.15, 30.0, 4001.5, 3995.5, 3996.5, 3998.0, 3994.5, 3997.5, 3999.0, 3996.0, 3998.0, 3999.0, 3995.5, 3995.5, 3997.0, 3993.5, 3993.5, 3994.0, 3990.5, 3993.0, 3996.5, 3991.0, 3994.0, 3995.5, 3989.5, 3990.5, 3993.5, 3989.5, 3993.5, 3998.5, 3990.5, 3996.5, 4000.5, 3995.0, 3998.5, 3999.5, 3997.5, 3999.0, 3999.0, 3996.0, 3996.5, 4001.0, 3994.5, 3999.5, 4003.0, 3999.0, 4002.0, 4002.0, 4001.5, 4002.0, 4004.5, 4000.5, 4001.5, 4002.0, 3995.5, 3998.0, 4000.5, 3995.0, 3996.0, 3997.0, 3993.0, 3994.0, 3999.5, 3992.5, 3997.0, 4001.5, 3995.5, 3999.5, 4000.0, 3999.0, 4000.0, 4005.5, 3997.0, 4003.5, 4005.5, 3998.5, 4000.5, 4002.0, 3995.5, 3997.5, 4000.0, 3997.0, 3998.5, 4001.5, 3992.0, 3995.0, 4001.5, 3995.0, 3999.0, 4001.5, 3998.5, 4001.5];
        assert_eq!(tl(&a).unwrap(), vec![1.0, -1.0, 7.0, 3989.5, 20.0, 3992.5]);
        assert_eq!(tl(&[5.0, 5.0, 2.0, 0.15, 0.0]).unwrap(), vec![0.0]);
    }
}
