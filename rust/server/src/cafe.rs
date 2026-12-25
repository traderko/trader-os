//! ✍ 카페 글 틀 · AI 분석 (services/cafe_post.py post · analysis 와 같은 답) - 웹 일지 탭 → 카페 글
//!   언제나 승패 · R 만 (금액 · 잔고 · 수익률 없음)
use crate::jn::{label_of, Tr};
use serde_json::{json, Value};
use std::path::Path;

const WD: [&str; 7] = ["월", "화", "수", "목", "금", "토", "일"];
const ORDER: [&str; 4] = ["nasdaq", "gold", "oil", "btc"];
const SEP: &str = "\n\n\n---------------------------------------\n\n\n";

fn gorder(g: &str) -> (usize, String) {
    (ORDER.iter().position(|x| *x == g).unwrap_or(ORDER.len()), g.to_string())
}

fn ymd(d: i64) -> (i64, i64, i64) {
    crate::lock::civil_from_days(d)
}

fn wd(d: i64) -> usize {
    (d + 3).rem_euclid(7) as usize
}

fn title(a: i64, b: i64, labels: &[String]) -> String {
    let ((y1, m1, d1), (y2, m2, d2)) = (ymd(a), ymd(b));
    let head = format!("{:02}년 {m1}월 {d1}일", y1 % 100);
    let tail = if a == b { String::new() } else if (y1, m1) == (y2, m2) { format!(" - {d2}일") } else if y1 == y2 { format!(" - {m2}월 {d2}일") } else { format!(" - {:02}년 {m2}월 {d2}일", y2 % 100) };
    format!("{head}{tail} {} 거래", labels.join(", "))
}

fn head(d: i64, label: &str) -> String {
    let (y, m, dd) = ymd(d);
    format!("<{:02}년 {m}월 {dd}일 ({}) - {label}>", y % 100, WD[wd(d)])
}

fn hm(t: f64) -> String {
    let s = (t.floor() as i64) + 9 * 3600;
    let r = s.rem_euclid(86400);
    format!("{:02}{:02}", r / 3600, r % 3600 / 60)
}

type Day = (i64, Vec<((i64, String), Vec<Tr>)>);

/// _collect - 날마다 (계좌, 종목) → 거래들
fn collect(data: &Path, st: &Value, a: i64, b: i64, aids: &[Option<i64>]) -> Option<Vec<Day>> {
    let mut out = vec![];
    for d in a..=b {
        let (f, t) = crate::jn::day_range(d);
        let mut by: Vec<((i64, String), Vec<Tr>)> = vec![];
        for aid in aids {
            for (k, v) in crate::jn::trades_for(data, st, f, t, *aid)? {
                match by.iter_mut().find(|e| e.0 == k) { Some(e) => e.1 = v, None => by.push((k, v)) }
            }
        }
        out.push((d, by));
    }
    Some(out)
}

fn fmt1(x: f64) -> String {
    format!("{:+.1}", x)
}

fn daily_r(data: &[Day], groups: &[String]) -> String {
    let (mut lines, mut tr, mut dw, mut dl, mut tw, mut tl, mut skip) = (Vec::<String>::new(), 0.0f64, 0, 0, 0i64, 0i64, 0);
    for (d, by) in data {
        if by.is_empty() {
            continue;
        }
        let mut per: Vec<(String, [f64; 4])> = vec![];
        for ((_, g), ts) in by {
            let i = match per.iter().position(|x| &x.0 == g) { Some(i) => i, None => { per.push((g.clone(), [0.0; 4])); per.len() - 1 } };
            let p = &mut per[i].1;
            p[0] += ts.iter().filter(|t| t.pnl > 0.0).count() as f64;
            p[1] += ts.iter().filter(|t| t.pnl < 0.0).count() as f64;
            for t in ts {
                match crate::jn::r_of(t.pnl, t.bal) {
                    None => skip += 1,
                    Some(v) => { p[2] += v; p[3] += 1.0; }
                }
            }
        }
        let has = per.iter().any(|p| p.1[3] != 0.0);
        let mut r = 0.0;
        for p in &per { r += p.1[2]; }
        let w: i64 = per.iter().map(|p| p.1[0] as i64).sum();
        let l: i64 = per.iter().map(|p| p.1[1] as i64).sum();
        tr += r;
        tw += w;
        tl += l;
        if has {
            dw += (r > 0.0) as i64;
            dl += (r < 0.0) as i64;
        }
        let parts: Vec<String> = groups.iter().filter_map(|g| per.iter().find(|p| &p.0 == g).map(|p| {
            format!("{} {}승 {}패{}", label_of(g), p.1[0] as i64, p.1[1] as i64, if p.1[3] != 0.0 { format!(" {}R", fmt1(p.1[2])) } else { String::new() })
        })).collect();
        let (_, m, dd) = ymd(*d);
        lines.push(format!("{m}/{dd} ({})  {}{}", WD[wd(*d)], parts.join(" · "), if has { format!("  →  {}R", fmt1(r)) } else { "  (잔고가 작아 R 생략)".into() }));
    }
    if lines.is_empty() {
        return "거래 없음".into();
    }
    let rate = if tw + tl > 0 { format!(" (승률 {:.0}%)", tw as f64 / (tw + tl) as f64 * 100.0) } else { String::new() };
    lines.push(String::new());
    lines.push(format!("합계 {tw}승 {tl}패{rate} · {}R · 이긴 날 {dw} · 진 날 {dl}", fmt1(tr)));
    lines.push(format!("(1R = 잔고의 1% · 규칙의 비중 1%{}", if skip > 0 { format!(" · 잔고 $50 미만이던 거래 {skip}건은 R 에서 뺌)") } else { ")".into() }));
    lines.join("\n")
}

/// post → Ok(글 틀) · Err(Some(400 글)) · Err(None) = Python 에게
pub fn post(data: &Path, a: i64, b: i64, aids: &[Option<i64>]) -> Result<Value, Option<String>> {
    if b < a {
        return Err(Some("끝 날짜가 시작 날짜보다 앞이에요".into()));
    }
    if b - a + 1 > 31 {
        return Err(Some("기간은 31일까지".into()));
    }
    let st = crate::settings::get(data).map_err(|_| None)?;
    let days = collect(data, &st, a, b, aids).ok_or(None)?;
    let mut groups: Vec<String> = vec![];
    for (_, by) in &days {
        for ((_, g), _) in by {
            if !groups.contains(g) {
                groups.push(g.clone());
            }
        }
    }
    groups.sort_by_key(|g| gorder(g));
    if groups.is_empty() {
        return Err(Some("이 기간에 청산한 거래가 없어요".into()));
    }
    let labels: Vec<String> = groups.iter().map(|g| label_of(g)).collect();
    let mut bl: Vec<Value> = vec![json!({"t": "text", "s": title(a, b, &labels)}), json!({"t": "text", "s": SEP})];
    let mut keys: Vec<String> = vec![];
    for g in &groups {
        let mut first = true;
        for (d, by) in &days {
            let mut sorted_by: Vec<&((i64, String), Vec<Tr>)> = by.iter().collect();
            sorted_by.sort_by(|x, y| x.0.cmp(&y.0));
            let mut ss: Vec<(i64, Vec<Tr>)> = vec![];
            for ((acc, gg), ts) in sorted_by {
                if gg == g {
                    for s in crate::jn::sessions(ts) {
                        ss.push((*acc, s));
                    }
                }
            }
            ss.sort_by(|x, y| { let m = |s: &Vec<Tr>| s.iter().map(|t| t.open).fold(f64::INFINITY, f64::min); m(&x.1).partial_cmp(&m(&y.1)).unwrap_or(std::cmp::Ordering::Equal) });
            if ss.is_empty() && wd(*d) >= 5 {
                continue;
            }
            bl.push(json!({"t": "text", "s": format!("{}{}", if first { "" } else { "\n\n\n" }, head(*d, &label_of(g)))}));
            first = false;
            if ss.is_empty() {
                bl.push(json!({"t": "text", "s": "거래 없음"}));
            }
            for (_, s) in &ss {
                // 첫 거래가 들어 있는 계좌 (by 순서)
                let acc = by.iter().find(|((_, gg), ts)| gg == g && ts.iter().any(|t| t.id == s[0].id)).map(|e| e.0 .0).ok_or(None)?;
                let k = crate::jn::sess_key(*d, acc, g, s);
                let t0 = s.iter().map(|t| t.open).fold(f64::INFINITY, f64::min);
                keys.push(k.clone());
                let (_, m, dd) = ymd(*d);
                bl.push(json!({"t": "img", "key": k, "name": format!("{:02}_{m:02}{dd:02}_{}_{}.png", keys.len(), label_of(g), hm(t0))}));
                bl.push(json!({"t": "note", "key": k}));
            }
        }
        bl.push(json!({"t": "text", "s": SEP}));
    }
    for x in [json!({"t": "text", "s": "<일일 결과>"}), json!({"t": "text", "s": daily_r(&days, &groups)}), json!({"t": "text", "s": SEP}),
              json!({"t": "text", "s": "<AI 분석>"}), json!({"t": "analysis"}), json!({"t": "text", "s": SEP}), json!({"t": "text", "s": "감사합니다."})] {
        bl.push(x);
    }
    let iso = |d: i64| { let (y, m, dd) = ymd(d); format!("{y:04}-{m:02}-{dd:02}") };
    Ok(json!({"start": iso(a), "end": iso(b), "groups": groups, "keys": keys, "blocks": bl}))
}

/// Python 숫자 그대로 (int 는 int · float 는 repr)
fn pnum(v: &Value) -> String {
    match v {
        Value::Number(n) if n.is_f64() => crate::backup::py_float(n.as_f64().unwrap_or(0.0)),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => (if *b { "True" } else { "False" }).into(),
        o => crate::settings::py_str(o),
    }
}

/// sum(x or 0 for …) - int 끼리면 int
fn psum<'a>(xs: impl Iterator<Item = Option<&'a Value>>) -> Option<Value> {
    let (mut i, mut f, mut is_f) = (0i64, 0.0f64, false);
    for x in xs {
        match x {
            Some(Value::Number(n)) if n.is_i64() => { if is_f { f += n.as_i64()? as f64 } else { i += n.as_i64()? } }
            Some(Value::Number(n)) => { if !is_f { f = i as f64; is_f = true; } f += n.as_f64()?; }
            Some(v) if crate::pyfmt::truthy(Some(v)) => return None,
            _ => {}
        }
    }
    Some(if is_f { json!(f) } else { json!(i) })
}

fn num(v: Option<&Value>) -> f64 {
    v.and_then(|x| x.as_f64()).unwrap_or(0.0)
}

fn u(v: f64) -> String {
    format!("{v:+.2}R")
}

/// analysis → Ok({text, missing}) · Err(Some(400 글)) · Err(None) = Python 에게
pub fn analysis(data: &Path, a: i64, b: i64, aids: &[Option<i64>]) -> Result<Value, Option<String>> {
    let p = post(data, a, b, aids)?;
    let keys: Vec<String> = p["keys"].as_array().ok_or(None)?.iter().filter_map(|k| k.as_str().map(String::from)).collect();
    let mut infos: Vec<(String, serde_json::Map<String, Value>)> = vec![];
    let mut missing = 0;
    for k in &keys {
        match std::fs::read(data.join("journal").join(format!("{k}.r.json"))) {
            Err(_) => missing += 1,
            Ok(bs) => match serde_json::from_slice::<Value>(&bs) {
                Ok(Value::Object(m)) => infos.push((k.clone(), m)),
                Ok(_) => return Err(None),
                Err(_) => missing += 1,
            },
        }
    }
    if infos.is_empty() {
        return Ok(json!({"text": "(그림을 다 그린 뒤에 만들어져요)", "missing": missing}));
    }
    let bal = |i: &serde_json::Map<String, Value>| num(i.get("bal"));
    let v_of = |i: &serde_json::Map<String, Value>| crate::jn::r_of(num(i.get("pnl")), bal(i));
    struct Rw { m: f64, pnl: Option<f64>, over: bool }
    let mut rs: Vec<Rw> = vec![];
    for (_, i) in &infos {
        for r in i.get("rows").and_then(|x| x.as_array()).cloned().unwrap_or_default() {
            let m = r.get("pnl").and_then(|x| x.as_f64()).ok_or(None)?;
            rs.push(Rw { m, pnl: crate::jn::r_of(m, bal(i)), over: crate::pyfmt::truthy(r.get("over")) });
        }
    }
    let mut pnl = 0.0;
    let mut r_skip = 0;
    for (_, i) in &infos {
        match v_of(i) { Some(v) => pnl += v, None => r_skip += 1 }
    }
    let n_win = rs.iter().filter(|r| r.m > 0.0).count();
    let n_loss = rs.iter().filter(|r| r.m < 0.0).count();
    let wins: Vec<f64> = rs.iter().filter(|r| r.m > 0.0).filter_map(|r| r.pnl).collect();
    let losses: Vec<f64> = rs.iter().filter(|r| r.m < 0.0).filter_map(|r| r.pnl).collect();
    let mean = |xs: &[f64]| if xs.is_empty() { 0.0 } else { let mut s = 0.0; for x in xs { s += x; } s / xs.len() as f64 };
    let (aw, al) = (mean(&wins), mean(&losses));
    let over = rs.iter().filter(|r| r.over).count();
    let maxx = infos.iter().map(|(_, i)| num(i.get("maxx"))).fold(0.0f64, |a, b| if b > a { b } else { a });
    let mut wi = 0;
    for (j, (_, i)) in infos.iter().enumerate() {
        if num(i.get("dd")) > num(infos[wi].1.get("dd")) {
            wi = j;
        }
    }
    let (worst_k, worst) = (&infos[wi].0, &infos[wi].1);
    let dd = num(worst.get("dd"));
    let dd10 = infos.iter().filter(|(_, i)| num(i.get("dd")) > 10.0).count();
    let flips = psum(infos.iter().map(|(_, i)| i.get("flips"))).ok_or(None)?;
    let rev = psum(infos.iter().map(|(_, i)| i.get("revenge"))).ok_or(None)?;
    let nsum = psum(infos.iter().map(|(_, i)| i.get("n"))).ok_or(None)?;
    let mut spots: Vec<(String, Value)> = vec![];
    for (_, i) in &infos {
        if let Some(Value::Object(sp)) = i.get("spots") {
            for (k, v) in sp {
                match spots.iter_mut().find(|x| &x.0 == k) {
                    Some(e) => e.1 = psum([Some(&e.1), Some(v)].into_iter()).ok_or(None)?,
                    None => spots.push((k.clone(), psum([Some(v)].into_iter()).ok_or(None)?)),
                }
            }
        }
    }
    let day_of = |k: &str| -> String { format!("{}/{}", k[4..6].parse::<i64>().unwrap_or(0), k[6..8].parse::<i64>().unwrap_or(0)) };
    let grp = |i: &serde_json::Map<String, Value>| i.get("group").and_then(|g| g.as_str()).map(String::from);
    let mut l = vec![format!("묶음 {}개 · 거래 {}건 ({}줄) · {n_win}승 {n_loss}패 · 결과 {}{}", infos.len(), pnum(&nsum), rs.len(), u(pnl),
                             if r_skip > 0 { format!(" (잔고가 작던 묶음 {r_skip}개는 R 에서 뺌)") } else { String::new() })];
    if !rs.is_empty() {
        let rr = if al != 0.0 { format!(" · 손익비 {:.2}", aw / -al) } else { String::new() };
        l.push(format!("· 줄 기준 승률 {:.0}%{}", n_win as f64 / rs.len() as f64 * 100.0,
                       if !wins.is_empty() || !losses.is_empty() { format!(" · 평균 이익 {} / 평균 손실 {}{rr}", u(aw), u(al)) } else { String::new() }));
    }
    l.push(format!("· 비중: 1% 기준의 1.5배 넘긴 진입 {over}줄 / {}줄 · 가장 큰 진입 {maxx:.1}배", rs.len()));
    let wg = grp(worst).ok_or(None)?;
    l.push(format!("· 묶음 손실 최대 {dd:.1}% ({} {}) · 10% 넘긴 묶음 {dd10}개", day_of(worst_k), label_of(&wg)));
    l.push(format!("· 반대 방향 연속 진입 {}번 · 손절 5분 안 재진입 {}번", pnum(&flips), pnum(&rev)));
    if !spots.is_empty() && !(spots.len() == 1 && spots[0].0 == "?") {
        let mut ss = spots.clone();
        ss.sort_by(|x, y| num(Some(&y.1)).partial_cmp(&num(Some(&x.1))).unwrap_or(std::cmp::Ordering::Equal));
        l.push(format!("· 매물대 위치: {}", ss.iter().filter(|x| x.0 != "?").map(|(k, v)| format!("{k} {}", pnum(v))).collect::<Vec<_>>().join(" · ")));
    }
    let mut by: Vec<(String, Vec<&serde_json::Map<String, Value>>)> = vec![];
    for (_, i) in &infos {
        let g = grp(i).ok_or(None)?;
        match by.iter_mut().find(|x| x.0 == g) { Some(e) => e.1.push(i), None => by.push((g, vec![i])) }
    }
    if by.len() > 1 {
        by.sort_by_key(|x| gorder(&x.0));
        let mut parts = vec![];
        for (g, is) in &by {
            let grs: Vec<Value> = is.iter().flat_map(|i| i.get("rows").and_then(|x| x.as_array()).cloned().unwrap_or_default()).collect();
            if grs.is_empty() {
                continue;
            }
            let w = grs.iter().filter(|r| num(r.get("pnl")) > 0.0).count();
            let gv: Vec<f64> = is.iter().filter_map(|i| v_of(i)).collect();
            let mut sgv = 0.0;
            for x in &gv { sgv += x; }
            parts.push(format!("{} {} (승률 {:.0}%)", label_of(g), if gv.is_empty() { String::new() } else { u(sgv) }, w as f64 / grs.len() as f64 * 100.0).replace("  (", " ("));
        }
        l.push(format!("· 종목별: {}", parts.join(" · ")));
    }
    let goods: Vec<&(String, serde_json::Map<String, Value>)> = infos.iter().filter(|(_, i)| crate::pyfmt::truthy(i.get("good"))).collect();
    if !goods.is_empty() {
        let best = |i: &serde_json::Map<String, Value>| i.get("rows").and_then(|x| x.as_array()).map(|a| a.iter().filter(|r| num(r.get("pnl")) > 0.0 && !crate::pyfmt::truthy(r.get("over"))).map(|r| num(r.get("pnl"))).fold(0.0f64, |a, b| if b > a { b } else { a })).unwrap_or(0.0);
        let mut bi = 0;
        for (j, g) in goods.iter().enumerate() {
            if best(&g.1) > best(&goods[bi].1) {
                bi = j;
            }
        }
        let (k, i) = goods[bi];
        l.push(String::new());
        l.push(format!("👍 잘한 점: {} {} {}", day_of(k), label_of(&grp(i).ok_or(None)?), crate::settings::py_str(&i["good"])));
    }
    let sp = |k: &str| spots.iter().find(|x| x.0 == k).map(|x| num(Some(&x.1))).unwrap_or(0.0);
    let (edge, mid) = (sp("끝자락"), sp("중간") + sp("불리"));
    let mut by_t1: Vec<&(String, serde_json::Map<String, Value>)> = infos.iter().collect();
    by_t1.sort_by(|x, y| num(y.1.get("t1")).partial_cmp(&num(x.1.get("t1"))).unwrap_or(std::cmp::Ordering::Equal));
    let unit = by_t1.iter().find(|x| crate::pyfmt::truthy(x.1.get("unit"))).map(|x| num(x.1.get("unit"))).unwrap_or(0.0);
    let flips_n = num(Some(&flips));
    let rev_n = num(Some(&rev));
    let n_inf = infos.len() as f64;
    let nxt = if dd10 > 0 {
        format!("묶음 손실이 잔고의 10%를 넘은 적이 {dd10}번 - 10%에 닿으면 그 묶음은 끝")
    } else if !rs.is_empty() && over as f64 / rs.len() as f64 > 0.3 {
        let pc = over as f64 / rs.len() as f64 * 100.0;
        if unit != 0.0 { format!("진입의 {pc:.0}%가 1% 기준을 넘었어요 - 한 번에 {unit:.2}lot 정도로") } else { format!("진입의 {pc:.0}%가 1% 기준을 넘었어요 - 랏 줄이기") }
    } else if al != 0.0 && -al > aw * 1.2 {
        "평균 손실이 평균 이익보다 커요 - 틀린 범위(매물대 밖)를 정해 두고 거기서 바로 정리".into()
    } else if flips_n >= 3.0 * n_inf {
        format!("방향을 자주 바꿨어요 ({}번) - 익절은 해도 반대 진입은 쉬기", pnum(&flips))
    } else if rev_n >= 2.0 * n_inf {
        format!("손절 뒤 5분 안에 다시 들어간 게 {}번 - 손절하면 한 번 쉬기", pnum(&rev))
    } else if mid > edge {
        "매물대 중간 · 불리한 쪽 진입이 끝자락보다 많았어요 - 끝자락까지 기다리기".into()
    } else {
        "규칙을 잘 지켰어요 - 이대로".into()
    };
    l.push(format!("✋ 다음에 하나만: {nxt}"));
    if missing > 0 {
        l.push(format!("(아직 안 그린 묶음 {missing}개는 빠짐)"));
    }
    Ok(json!({"text": l.join("\n"), "missing": missing}))
}
