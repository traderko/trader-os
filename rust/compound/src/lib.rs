//! 💹 복리 계산기 - web_ui/index.html 의 ccRun 과 같은 계산 (services/compound.py 와도 같음)
//!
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
}
