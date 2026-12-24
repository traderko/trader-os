//! 💹 텔레그램 /복리 (/compound) - services/compound.py 와 같은 계산 · 글 · 그림 (고정 수익률일 때만)
//!   변동성 반영(랜덤) · 도움말은 Python

use regex::Regex;
use serde_json::{json, Value};
use std::sync::OnceLock;

struct P {
    principal: f64,
    rate: f64,
    periods: i64,
    deposit: f64,
    withdraw: f64,
    vol: f64,
    stop: f64,
    per: &'static str,
}

fn re(p: &str) -> Regex {
    Regex::new(p).unwrap()
}

fn fl(s: &str) -> Option<f64> {
    if s.chars().any(|c| !(c.is_ascii_digit() || c == '.' || c == '-')) {
        return None;                                   // 다른 나라 숫자 글자 - Python 에게
    }
    s.parse::<f64>().ok()
}

fn parse(args: &str) -> Option<P> {
    let mut s = args.replace(',', "").replace('$', "");
    let mut p = P { principal: 1000.0, rate: 2.0, periods: 252, deposit: 0.0, withdraw: 0.0, vol: 0.0, stop: 10.0, per: "일" };
    let keys: [(&str, &str); 11] = [("추가", "deposit"), ("입금", "deposit"), ("인출", "withdraw"), ("변동성", "vol"), ("변동", "vol"), ("손절", "stop"),
                                    ("원금", "principal"), ("시드", "principal"), ("기간", "periods"), ("수익률", "rate"), ("수익", "rate")];
    let mut got: Vec<&str> = vec![];
    let mut periods_f: Option<f64> = None;
    for (k, f) in keys {
        let r = re(&format!(r"{k}\s*(-?[\d.]+)\s*%?"));
        if let Some(m) = r.captures(&s) {
            if got.contains(&f) {
                continue;
            }
            let v = fl(&m[1])?;
            match f {
                "deposit" => p.deposit = v,
                "withdraw" => p.withdraw = v,
                "vol" => p.vol = v,
                "stop" => p.stop = v,
                "principal" => p.principal = v,
                "periods" => periods_f = Some(v),
                _ => p.rate = v,
            }
            got.push(f);
            let w = m.get(0).unwrap();
            s = format!("{} {}", &s[..w.start()], &s[w.end()..]);
        }
    }
    for w in ["년", "월", "일"] {
        let r = re(&format!(r"(^|\s){w}(\s|$)"));
        if r.is_match(&s) {
            p.per = w;
            s = r.replace_all(&s, " ").to_string();
        }
    }
    static PCT: OnceLock<Regex> = OnceLock::new();
    static NUM: OnceLock<Regex> = OnceLock::new();
    let pct_re = PCT.get_or_init(|| re(r"(-?[\d.]+)\s*%"));
    let mut pct = vec![];
    for c in pct_re.captures_iter(&s) {
        pct.push(fl(&c[1])?);
    }
    let s2 = pct_re.replace_all(&s, " ").to_string();
    let num_re = NUM.get_or_init(|| re(r"-?\d+(?:\.\d+)?"));
    let mut nums = vec![];
    for c in num_re.find_iter(&s2) {
        nums.push(fl(c.as_str())?);
    }
    if !pct.is_empty() && !got.contains(&"rate") {
        p.rate = pct[0];
    }
    if !nums.is_empty() && !got.contains(&"principal") {
        p.principal = nums.remove(0);
    }
    let periods = if !nums.is_empty() && !got.contains(&"periods") {
        nums[0].trunc()
    } else if let Some(v) = periods_f {
        v.trunc()
    } else {
        (match p.per { "일" => 252, "월" => 12, _ => 10 }) as f64
    };
    if !periods.is_finite() {
        return None;
    }
    p.periods = (periods as i64).clamp(1, 10000);
    Some(p)
}

struct Row {
    i: i64,
    gain: f64,
    bal: f64,
    w: f64,
}

fn unit(per: &str) -> &'static str {
    match per { "일" => "일째", "월" => "개월", _ => "년" }
}

fn m(v: f64) -> String {
    let a = if v.abs() < 1e15 { format!("${}", crate::live::fc(v.abs(), 2, false)) } else {
        let e = format!("{:.3e}", v.abs());
        let (mm, ex) = e.split_once('e').unwrap();
        let x: i32 = ex.parse().unwrap();
        format!("${mm}e{}{:02}", if x < 0 { '-' } else { '+' }, x.abs())
    };
    (if v < 0.0 { "-" } else { "" }).to_string() + &a
}

fn sg(v: f64) -> String {
    (if v >= 0.0 { "+" } else { "" }).to_string() + &m(v)
}

/// (글, 그림) - 변동성이 있거나 도움말이면 None
pub fn run(args: &str) -> Option<(String, Vec<u8>)> {
    let a = args.trim_matches(crate::tgset::py_space);
    if ["도움", "도움말", "help", "?"].contains(&a) {
        return None;
    }
    let p = parse(args)?;
    if p.vol > 0.0 {
        return None;                                   // 랜덤 - Python 이
    }
    let (rate, wd, dep) = (p.rate / 100.0, p.withdraw / 100.0, p.deposit);
    let mut bal = p.principal;
    let (mut paid, mut wsum, mut peak, mut mdd) = (bal, 0.0f64, bal, 0.0f64);
    let mut rows: Vec<Row> = vec![];
    for i in 1..=p.periods {
        let gain = bal * rate;
        bal += gain;
        let w = if wd > 0.0 && gain > 0.0 { gain * wd } else { 0.0 };
        bal -= w;
        wsum += w;
        bal += dep;
        paid += dep;
        if bal <= 0.0 {
            bal = 0.0;
        }
        peak = peak.max(bal);
        if peak > 0.0 {
            mdd = mdd.min((bal - peak) / peak);
        }
        rows.push(Row { i, gain: gain - w, bal, w });
        if bal <= 0.0 {
            break;
        }
    }
    let per = p.per;
    let g = crate::pyfmt::g;
    let mut head = format!("💹 <b>복리 계산</b> · 원금 {} · {per}마다 {}% (고정) · {}{}", m(p.principal), g(p.rate), rows.len(), unit(per).replace('째', ""));
    if p.deposit != 0.0 {
        head += &format!(" · 추가 {}", m(p.deposit));
    }
    if p.withdraw != 0.0 {
        head += &format!(" · 이익의 {}% 인출", g(p.withdraw));
    }
    let pct = if paid != 0.0 { (bal / paid - 1.0) * 100.0 } else { 0.0 };
    let mut lines = vec![head, String::new(), format!("총 납입원금  {}", m(paid)), format!("총 손익  {}", sg(bal + wsum - paid)),
                         format!("<b>최종 자산  {}</b>  ({}%)", m(bal), crate::live::fc(pct, 1, true)), format!("최대 낙폭  {:.1}%", mdd * 100.0)];
    if p.withdraw != 0.0 {
        lines.push(format!("총 인출  {}", m(wsum)));
        lines.push(format!("증거금 + 인출  {}", m(bal + wsum)));
    }
    if !rows.is_empty() {
        lines.push(String::new());
        lines.push(format!("<b>{per}별</b> (구간 수익 · 계좌 자산)"));
        let step = ((rows.len() / 10) as i64).max(1);
        let mut pick: Vec<&Row> = rows.iter().filter(|r| r.i % step == 0).take(10).collect();
        let last = rows.last().unwrap();
        if pick.last().map(|r| r.i) != Some(last.i) {
            pick.push(last);
        }
        for r in pick {
            lines.push(format!("{}{}  {}  →  {}{}", r.i, unit(per), sg(r.gain), m(r.bal), if r.w != 0.0 { " 💸" } else { "" }));
        }
    }
    let mut text = lines.join("\n");
    if a.is_empty() {
        text += "\n\n💹 <b>복리 계산기</b>\n<code>/복리 1000 2% 252</code>  원금 $1000 · 주기당 2% · 252주기 (기본 주기 = 일)\n더 붙이기 (순서 상관없음):\n• <code>월</code> · <code>년</code>  주기 (기본 일)\n• <code>추가 100</code>  주기마다 추가 입금 $\n• <code>인출 50%</code>  이익 난 주기에 이익의 50% 인출\n• <code>변동 1.2%</code>  변동성 반영 (주기 수익률이 표준편차 1.2% 로 흔들림)\n• <code>손절 10%</code>  변동성 반영일 때 한 주기 손실을 -10% 에서 자름 (기본 10%)\n예: <code>/복리 1000 1.5% 60 월 추가 100 인출 30% 변동 3%</code>";
    }
    let xs: Vec<i64> = std::iter::once(0).chain(rows.iter().map(|r| r.i)).collect();
    let balv: Vec<f64> = std::iter::once(p.principal).chain(rows.iter().map(|r| r.bal)).collect();
    let paidv: Vec<f64> = xs.iter().map(|i| p.principal + p.deposit * *i as f64).collect();
    let png = crate::chart::compound_png(&json!({"xs": xs, "bal": balv, "paid": paidv, "per": per}))?;
    let _ = Value::Null;
    Some((text, png))
}
