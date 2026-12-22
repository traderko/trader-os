//! 🦀 TraderOS 서버용 Rust 계산 - Python 에서 `import traderos_rs`
//!
//! legs(candles, th) - services/oneway.py 의 legs() 와 똑같은 계산 (원웨이 다리 찾기)
//!   candles: 시간순 봉 목록 [{"h": 고가, "l": 저가, "t": 시각}, ...]
//!   th: 되돌림 허용 (가격). 다리 끝에서 th 넘게 되돌리면 그 자리에서 새 다리 시작
//!   반환: {"up": {...}, "down": {...}} - start(시작가) · end(끝) · pull(지금까지 되돌림) · t0 · t1 · len

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};

/// 다리 하나 (상승 또는 하락)
#[derive(Clone, Copy)]
struct Leg {
    start: f64,
    end: f64,
    pull: f64,
    t0: i64,
    t1: i64,
}

impl Leg {
    fn new(p: f64, t: i64) -> Self {
        Leg { start: p, end: p, pull: 0.0, t0: t, t1: t }
    }
}

/// 순수 계산 (Python 없이 시험할 수 있게 따로) - (고가, 저가, 시각) 목록
fn walk(bars: &[(f64, f64, i64)], th: f64) -> Option<(Leg, Leg)> {
    let mut it = bars.iter();
    let &(h0, l0, t0) = it.next()?;
    let mut up = Leg::new(l0, t0);
    let mut down = Leg::new(h0, t0);
    for &(h, l, t) in std::iter::once(&(h0, l0, t0)).chain(it) {
        // 상승 다리
        if l < up.start {
            up = Leg::new(l, t);                   // 시작보다 더 내려가면 시작점을 내림
        } else {
            if h > up.end {
                up.end = h;
                up.t1 = t;
                up.pull = 0.0;
            }
            up.pull = up.pull.max(up.end - l);
            if up.pull > th {
                up = Leg::new(l, t);               // 꺾임 → 되돌린 저점에서 새로
            }
        }
        // 하락 다리
        if h > down.start {
            down = Leg::new(h, t);
        } else {
            if l < down.end {
                down.end = l;
                down.t1 = t;
                down.pull = 0.0;
            }
            down.pull = down.pull.max(h - down.end);
            if down.pull > th {
                down = Leg::new(h, t);
            }
        }
    }
    Some((up, down))
}

fn leg_dict<'py>(py: Python<'py>, g: &Leg) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("start", g.start)?;
    d.set_item("end", g.end)?;
    d.set_item("pull", g.pull)?;
    d.set_item("t0", g.t0)?;
    d.set_item("t1", g.t1)?;
    d.set_item("len", (g.end - g.start).abs())?;
    Ok(d)
}

/// services/oneway.py legs() 와 같은 일 - 봉 목록에서 지금 살아 있는 상승 · 하락 다리
#[pyfunction]
fn legs<'py>(py: Python<'py>, candles: &Bound<'py, PyList>, th: f64) -> PyResult<Bound<'py, PyDict>> {
    let mut bars = Vec::with_capacity(candles.len());
    for c in candles.iter() {
        let h: f64 = c.get_item("h")?.extract()?;
        let l: f64 = c.get_item("l")?.extract()?;
        let t: i64 = c.get_item("t")?.extract::<f64>()? as i64;
        bars.push((h, l, t));
    }
    let out = PyDict::new(py);
    if let Some((up, down)) = walk(&bars, th) {
        out.set_item("up", leg_dict(py, &up)?)?;
        out.set_item("down", leg_dict(py, &down)?)?;
    }
    Ok(out)
}

/// 이 모듈이 어떤 Rust 로 빌드됐는지 (상태 표시용)
#[pyfunction]
fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[pymodule]
fn traderos_rs(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(legs, m)?)?;
    m.add_function(wrap_pyfunction!(version, m)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_up_leg() {
        // 100 → 110 까지 오르고 그 봉 저가 107 까지 3 되돌림 (허용 3, 넘어야 끊김) → 상승 다리 살아 있음
        let bars = [(101.0, 100.0, 0), (105.0, 102.0, 1), (110.0, 107.0, 2), (109.0, 108.0, 3)];
        let (up, down) = walk(&bars, 3.0).unwrap();
        assert_eq!((up.start, up.end, up.pull, up.t0, up.t1), (100.0, 110.0, 3.0, 0, 2));
        assert_eq!((down.start, down.end, down.pull, down.t0, down.t1), (110.0, 108.0, 1.0, 2, 3));
    }

    #[test]
    fn pullback_resets() {
        // 110 까지 갔다가 같은 봉 저가 104 → 6 되돌림 (허용 3) → 104 에서 새 상승 다리 (Python 결과와 같음)
        let bars = [(101.0, 100.0, 0), (110.0, 104.0, 1), (106.0, 105.0, 2)];
        let (up, down) = walk(&bars, 3.0).unwrap();
        assert_eq!((up.start, up.end, up.pull, up.t0, up.t1), (104.0, 106.0, 1.0, 1, 2));
        assert_eq!((down.start, down.end, down.pull, down.t0, down.t1), (110.0, 105.0, 1.0, 1, 2));
    }
}
