//! 🐍 Python 과 같은 글자 만들기 · 값 읽기 - 텔레그램 글이 한 글자도 다르지 않게

use serde_json::Value;

/// Python f"{x:g}" (유효숫자 6개 · 뒤 0 지움 · 아주 크거나 작으면 지수)
pub fn g(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let e = format!("{x:.5e}");
    let (m, ex) = e.split_once('e').unwrap();
    let exp: i32 = ex.parse().unwrap();
    let strip = |s: &str| -> String {
        if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s.to_string() }
    };
    if (-4..6).contains(&exp) {
        strip(&format!("{:.*}", (5 - exp) as usize, x))
    } else {
        format!("{}e{}{:02}", strip(m), if exp < 0 { '-' } else { '+' }, exp.abs())
    }
}

/// Python bool(v)
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// Python float(v) - Err(()) = Python 이 TypeError/ValueError (기본값으로) · None = 애매함 (Python 에게)
pub fn float(v: &Value) -> Option<Result<f64, ()>> {
    match v {
        Value::Bool(b) => Some(Ok(*b as i64 as f64)),
        Value::Number(n) => Some(Ok(n.as_f64()?)),
        Value::Null | Value::Array(_) | Value::Object(_) => Some(Err(())),
        Value::String(s) => {
            let t = s.trim();
            if t.contains('_') || t.is_empty() && !s.is_empty() {
                return None;
            }
            match t.parse::<f64>() {
                Ok(x) if x.is_finite() => Some(Ok(x)),
                Ok(_) => None,                          // inf · nan - Python 은 받지만 그 뒤가 애매
                Err(_) => Some(Err(())),
            }
        }
    }
}

/// Python x ** y (C 의 pow 를 그대로 - 컴파일러가 x ** 0.5 를 sqrt 로 바꾸지 않게)
pub fn pypow(x: f64, y: f64) -> f64 {
    x.powf(std::hint::black_box(y))
}

/// Python int(v)
pub fn int(v: &Value) -> Option<Result<i64, ()>> {
    match v {
        Value::Bool(b) => Some(Ok(*b as i64)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                return Some(Ok(i));
            }
            let f = n.as_f64()?;
            if f.is_finite() && f.abs() < 9e15 { Some(Ok(f.trunc() as i64)) } else { None }
        }
        Value::Null | Value::Array(_) | Value::Object(_) => Some(Err(())),
        Value::String(s) => {
            let t = s.trim();
            if t.contains('_') {
                return None;
            }
            match t.parse::<i64>() {
                Ok(i) => Some(Ok(i)),
                Err(_) => Some(Err(())),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::g;
    #[test]
    fn fmt_g() {
        for (x, s) in [(1.5, "1.5"), (3.0, "3"), (0.3, "0.3"), (10.0, "10"), (1e6, "1e+06"), (123456.0, "123456"), (1234567.0, "1.23457e+06"),
                       (0.0001, "0.0001"), (0.00001, "1e-05"), (2.0 / 3.0, "0.666667"), (100.0, "100"), (0.25, "0.25"), (-5.5, "-5.5")] {
            assert_eq!(g(x), s, "{x}");
        }
    }
}
