//! 📊 텔레그램 실시간 현황 글 · 버튼 (services/telegram_live.py build_text · _markup 과 같은 글)
//!   지금(1단계): Python 이 모은 재료(계좌 정보 · 포지션 · 잠금 상태 · 원웨이 · BOB · EA · 출금 줄)를 받아 글을 만듦
//!     → Python 이 1분에 한 번 자기 글과 맞춰 봄 (그림자 · POST /rs/live/render)
//!   다음: 재료도 Rust 가 직접 모으고 고정 메시지도 Rust 가 고침

use crate::pyfmt::g;
use serde_json::{json, Map, Value};

fn f64of(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::Bool(b)) => *b as i64 as f64,
        _ => 0.0,
    }
}

/// Python `x or 0` 를 실수로 (없음 · 0 · null → 0)
fn num(v: &Value, k: &str) -> f64 {
    f64of(v.get(k))
}

fn truthy(v: Option<&Value>) -> bool {
    crate::pyfmt::truthy(v)
}

/// Python 3.12 sum (Neumaier)
pub fn fsum(xs: impl IntoIterator<Item = f64>) -> f64 {
    let (mut s, mut c) = (0.0f64, 0.0f64);
    for x in xs {
        let t = s + x;
        if s.abs() >= x.abs() { c += (s - t) + x } else { c += (x - t) + s }
        s = t;
    }
    if c != 0.0 && c.is_finite() { s + c } else { s }
}

fn commas_int(digits: &str) -> String {
    let b = digits.as_bytes();
    let mut s = String::new();
    for (i, c) in b.iter().enumerate() {
        if i > 0 && (b.len() - i) % 3 == 0 {
            s.push(',');
        }
        s.push(*c as char);
    }
    s
}

/// Python f"{v:,.{d}f}" (plus=true 면 f"{v:+,.{d}f}")
pub fn fc(v: f64, d: usize, plus: bool) -> String {
    let t = format!("{:.*}", d, v);
    let (neg, body) = match t.strip_prefix('-') { Some(b) => (true, b.to_string()), None => (false, t) };
    let (i, f) = match body.split_once('.') { Some((i, f)) => (i.to_string(), Some(f.to_string())), None => (body.clone(), None) };
    let mut out = String::new();
    if neg { out.push('-') } else if plus { out.push('+') }
    out += &commas_int(&i);
    if let Some(f) = f {
        out.push('.');
        out += &f;
    }
    out
}

/// Python f"{v:+.{d}f}" (쉼표 없음)
fn fp(v: f64, d: usize) -> String {
    let t = format!("{:.*}", d, v);
    if t.starts_with('-') { t } else { format!("+{t}") }
}

fn ff(v: f64) -> String {
    fc(v, 2, false)
}

fn fs(v: f64) -> String {
    (if v > 0.0 { "+" } else { "" }).to_string() + &ff(v)
}

// ── 실시간 현황 덧붙이는 것 (internal_router.live_extras 와 같게) - Python 이 없을 때 ──
static WD_CACHE: std::sync::Mutex<Option<std::collections::HashMap<i64, (f64, String)>>> = std::sync::Mutex::new(None);

fn now_f() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// 오늘 출금 가능 줄 (telegram_live._withdraw_line) - 1분에 한 번 뒤에서 구하고 지금은 직전 값
fn withdraw_line(data: &std::path::Path, http: &reqwest::Client, st: &Value, aid: i64) -> String {
    let now = now_f();
    let (stale, cur) = {
        let mut g = WD_CACHE.lock().unwrap();
        let m = g.get_or_insert_with(Default::default);
        let hit = m.get(&aid).cloned();
        let stale = hit.as_ref().map(|h| now - h.0 >= 60.0).unwrap_or(true);
        let cur = hit.map(|h| h.1).unwrap_or_default();
        if stale {
            m.insert(aid, (now, cur.clone()));
        }
        (stale, cur)
    };
    if stale {
        let (d, h, disp) = (data.to_path_buf(), http.clone(), st["display"].clone());
        tokio::spawn(async move {
            let r = tokio::time::timeout(std::time::Duration::from_secs(10), crate::withdraw::rule(&d, &h, aid)).await.ok().flatten();
            let Some(r) = r else { return };
            let fx = Fx { rate: crate::fx::rate().map(|x| x.0), krw: truthy(disp.get("krw")), bal: false, sltp_raw: false };
            let text = if r.get("available").map(|v| truthy(Some(v))).unwrap_or(true) {
                let f = |k: &str| r[k].as_f64().unwrap_or(0.0);
                let base = if truthy(r.get("reset")) { "재입금 뒤 순수익" } else { "오늘 순수익" };
                let s = |v: f64| format!("{}{}", if v > 0.0 { "+" } else { "" }, fc(v, 2, false));
                let mut t = format!("출금 가능 <b>{}</b>{} · {base} {}{}의 {}%", fc(f("withdrawable"), 2, false), fx.suffix(f("withdrawable"), false),
                                    s(f("net_profit")), fx.suffix(f("net_profit"), true), crate::pyfmt::g(f("pct")))
                    + &(if truthy(r.get("withdrawal_total")) { format!(" − 출금 {}", fc(f("withdrawal_total"), 2, false)) } else { String::new() });
                if truthy(r.get("over")) {
                    t += &format!("\n⚠️ 오늘 규칙보다 <b>{}</b> 더 출금", fc(f("over"), 2, false));
                }
                t
            } else { String::new() };
            let mut g = WD_CACHE.lock().unwrap();
            let m = g.get_or_insert_with(Default::default);
            let at = m.get(&aid).map(|x| x.0).unwrap_or(now_f());
            m.insert(aid, (at, text));
        });
    }
    cur
}

async fn extras_local(data: &std::path::Path, http: &reqwest::Client, st: &Value, ids: &[i64], connected: &[String]) -> Option<Value> {
    let saved = st.get("live_show").cloned().unwrap_or(Value::Null);
    let show = |k: &str| match saved.get(k) { Some(v) => truthy(Some(v)), None => true };
    let d = data.to_path_buf();
    let idv = ids.to_vec();
    let locks: Map<String, Value> = tokio::task::spawn_blocking(move || -> Option<Map<String, Value>> {
        let c = rusqlite::Connection::open(d.join("traderos.db")).ok()?;
        c.busy_timeout(std::time::Duration::from_secs(5)).ok()?;
        Some(idv.iter().map(|i| (i.to_string(), crate::lockx::full_state(&d, &c, *i).unwrap_or(Value::Null))).collect())
    }).await.ok().flatten()?;
    let mut ea = Map::new();
    let mut wd = Map::new();
    for i in ids {
        if show("ea") {
            let vi = crate::ea::version_info(data, *i);
            let latest = vi["latest"].as_str().unwrap_or("");
            if truthy(vi.get("dup")) {
                ea.insert(i.to_string(), json!(format!("⚠️ EA 가 두 개 돌고 있음 (새 v{} + 예전 것) · 다른 차트나 다른 PC 의 MT5 에서 예전 EA 를 빼세요", esc(latest))));
            } else if truthy(vi.get("outdated")) {
                let v = vi["version"].as_str().filter(|x| !x.is_empty()).map(|x| format!("v{}", esc(x))).unwrap_or_else(|| "예전 버전".into());
                ea.insert(i.to_string(), json!(format!("⚠️ EA {v} → 최신 v{} · <b>MT5를 재시작하세요</b> (아래 🔁 MT5 버튼)", esc(latest))));
            }
        }
        if show("withdraw") && connected.contains(&i.to_string()) {
            let t = withdraw_line(data, http, st, *i);
            wd.insert(i.to_string(), if t.is_empty() { Value::Null } else { json!(t) });
        }
    }
    Some(json!({"locks": locks, "ea": ea, "withdraw": wd, "oneway": [], "bob": []}))
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

/// 원화 (services/fx.py) - {rate, krw, krw_balance, krw_sltp}
pub struct Fx {
    pub rate: Option<f64>,
    pub krw: bool,
    pub bal: bool,
    pub sltp_raw: bool,
}

impl Fx {
    fn won(&self, v: f64, sign: bool) -> String {
        let r = self.rate.unwrap_or(0.0);
        let w = crate::fx::py_round(v * r);
        let s = if w < 0 { "-" } else if w > 0 && sign { "+" } else { "" };
        format!("{s}₩{}", commas_int(&w.unsigned_abs().to_string()))
    }
    fn ok(&self, v: f64) -> bool {
        matches!(self.rate, Some(r) if crate::fx::py_round(v * r) != 0)
    }
    pub fn suffix(&self, v: f64, sign: bool) -> String {
        if !self.krw || self.rate.is_none() || !self.ok(v) { String::new() } else { format!(" (≈{})", self.won(v, sign)) }
    }
    pub(crate) fn sltp_suffix(&self, v: f64) -> String {
        if !(self.krw && self.sltp_raw) || self.rate.is_none() || !self.ok(v) { String::new() } else { format!(" (≈{})", self.won(v, true)) }
    }
    pub fn bal_suffix_pub(&self, v: f64) -> String {
        self.bal_suffix(v)
    }
    fn bal_suffix(&self, v: f64) -> String {
        if !self.bal || self.rate.is_none() { String::new() } else { format!(" (≈{})", self.won(v, false)) }
    }
}

fn money(v: f64, fx: &Fx) -> String {
    (if v < 0.0 { "-" } else if v > 0.0 { "+" } else { "" }).to_string() + "$" + &ff(v.abs()) + &fx.suffix(v, true)
}

fn sw(v: f64, fx: &Fx) -> String {
    fs(v) + &fx.sltp_suffix(v)
}

fn pct(v: f64, base: f64) -> String {
    if base > 0.0 { format!(" ({}%)", fp(v / base * 100.0, 1)) } else { String::new() }
}

fn hm(sec: f64) -> String {
    let sec = (sec.trunc() as i64).max(0);
    let (h, m) = ((sec / 60) / 60, (sec / 60) % 60);
    if h > 0 { format!("{h}시간 {m}분") } else { format!("{m}분") }
}

/// 종목 묶음 (services/symbols.py) - [(접두어들, 아이콘, 1랏 1포인트 예비값)]
pub fn groups(st: &Value) -> Vec<(Vec<String>, Option<f64>)> {
    let dflt = json!([
        {"key": "gold", "point": 100, "names": ["XAUUSD", "GOLD"]},
        {"key": "nasdaq", "point": 1, "names": ["NAS100", "US100", "USTEC", "USTECH", "NDX100", "NQ100"]},
        {"key": "oil", "point": 100, "names": ["USOIL", "USOUSD", "XTIUSD", "WTI", "CRUDE"]},
        {"key": "btc", "point": 1, "names": ["BTCUSD", "BITCOIN", "BTC"]},
    ]);
    let src = match st.get("symbols") {
        Some(Value::Array(a)) if !a.is_empty() && a.iter().all(|g| g.is_object() && truthy(g.get("key")) && truthy(g.get("names"))) => Value::Array(a.clone()),
        _ => dflt,
    };
    src.as_array().unwrap().iter().map(|g| {
        let names = g["names"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(norm)).collect()).unwrap_or_default();
        let pt = match g.get("point") { Some(Value::Number(n)) => n.as_f64(), _ => None };
        (names, pt.filter(|x| *x != 0.0).or(pt))
    }).collect()
}

fn norm(s: &str) -> String {
    s.to_uppercase().chars().filter(|c| c.is_ascii_uppercase() || c.is_ascii_digit()).collect()
}

/// 1랏 1포인트 예비값 (묶음 없으면 None)
fn sym_pv(gs: &[(Vec<String>, Option<f64>)], sym: &str) -> Option<f64> {
    let n = norm(sym);
    if n.is_empty() {
        return None;
    }
    gs.iter().find(|(names, _)| names.iter().any(|x| n.starts_with(x.as_str()))).and_then(|(_, p)| *p)
}

fn kind_of(magic: Option<&Value>) -> Option<&'static str> {
    let m = match magic {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f.trunc() as i64))?,
        Some(Value::Bool(b)) => *b as i64,
        Some(Value::String(s)) => s.trim().parse().ok()?,
        _ => 0,
    };
    if !(71_700_000..71_800_000).contains(&m) {
        return None;
    }
    Some(if m >= 71_750_000 { "avg" } else { "ktr" })
}

fn digits(p: &Value) -> i64 {
    match p.get("digits") {
        Some(Value::Number(n)) if n.is_i64() || n.is_u64() => n.as_i64().unwrap_or(2),
        Some(Value::Bool(b)) => *b as i64,
        _ => 2,
    }
}

pub fn lock_line(s: &Value) -> String {
    if !truthy(Some(s)) {
        return "⚠️ 잠금 상태 확인 실패".into();
    }
    let reason = s.get("reason").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let why = if reason.starts_with("session_window") {
        let names: Vec<String> = s.get("session").and_then(|x| x.get("names")).and_then(|x| x.as_array())
            .map(|a| a.iter().map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string())).collect()).unwrap_or_default();
        (if names.is_empty() { String::new() } else { names.join("·") + " " }) + "집중 구간"
    } else {
        [("restricted_window", "정기 재확인"), ("consec_loss", "연속 손절"), ("manual", "수동 잠금")]
            .iter().find(|(k, _)| reason.starts_with(k)).map(|(_, v)| v.to_string()).unwrap_or(reason.clone())
    };
    let d = s.get("daily_loss").cloned().unwrap_or(Value::Null);
    let daily = if truthy(d.get("enabled")) { format!(" · 오늘 {}%", fp(-f64of(d.get("pct")), 1)) } else { String::new() };
    let locked = truthy(s.get("locked"));
    let rem = num(s, "remaining_sec");
    if reason == "off" && !locked {
        return format!("자동 잠금 꺼짐 (관리 화면 · 잠금 규칙){daily}");
    }
    if reason == "weekend" && !locked {
        return format!("주말 · 잠금 쉼 ({} 뒤 다시){daily}", hm(rem));
    }
    if locked {
        if reason == "manual" {
            let mk = s.get("manual_kind").and_then(|x| x.as_str()).unwrap_or("");
            if mk == "margin" {
                return format!("<b>증거금 잠금</b> · 사용률이 내려가면 풀림 (추가 진입은 바로 청산){daily}");
            }
            let what = match mk { "loss_limit" => "손실 한도 잠금", "whipsaw" => "양방향 손절 잠금", _ => "수동 잠금" };
            return format!("<b>{what}</b> · {} 뒤 해제{daily}", hm(rem));
        }
        return format!("<b>잠김</b> · {}{daily}", esc(&why));
    }
    format!("거래 가능 · {} 뒤 재확인{daily}", hm(rem))
}

fn margin_line(util: f64, info: &Value) -> String {
    let so0 = num(info, "margin_so_so");
    let so = if so0 != 0.0 { so0 } else { 50.0 };
    let mode = num(info, "margin_so_mode").trunc() as i64;
    let so_util = if mode == 0 && so > 0.0 { Some(100.0 * 100.0 / so) } else { None };
    let n = crate::fx::py_round(util / 5.0).clamp(0, 10) as usize;
    let bar = "▰".repeat(n) + &"▱".repeat(10 - n);
    let grade = if util < 10.0 { "여유" } else if util < 30.0 { "<b>주의</b> · 10% 넘음" } else { "⚠️ <b>위험</b> · 조금만 반대로 가도 청산" };
    let tail = match so_util { Some(u) if u != 0.0 && util > 0.0 => format!(" · 강제청산 {:.0}%", u), _ => String::new() };
    format!("증거금 <b>{:.1}%</b>  {bar}  {grade}{tail}", util)
}

/// services/risk.py liquidation + liq_line (현황용으로 바꾼 모양)
fn liq_lines(info: &Value, positions: &[Value]) -> Vec<String> {
    let (eq, used) = (num(info, "equity"), num(info, "margin"));
    if used <= 0.0 || eq <= 0.0 {
        return vec![];
    }
    let so = num(info, "margin_so_so");
    let room = if num(info, "margin_so_mode").trunc() as i64 == 1 { eq - so } else { let so = if so != 0.0 { so } else { 50.0 }; eq - used * so / 100.0 };
    let mut order: Vec<String> = vec![];
    let mut by: std::collections::HashMap<String, (f64, f64, f64, i64)> = Default::default();
    for p in positions {
        let cs = num(p, "contract_size");
        if cs == 0.0 {
            continue;
        }
        let sym = p["symbol"].as_str().unwrap_or("").to_string();
        if !by.contains_key(&sym) {
            let now = { let c = num(p, "price_current"); if c != 0.0 { c } else { num(p, "price_open") } };
            by.insert(sym.clone(), (0.0, 0.0, now, digits(p)));
            order.push(sym.clone());
        }
        let d = by.get_mut(&sym).unwrap();
        let sign = if num(p, "type") as i64 == 0 { 1.0 } else { -1.0 };
        d.0 += sign * num(p, "volume") * cs;
        d.1 += sign * num(p, "volume");
    }
    let mut out: Vec<(f64, String)> = vec![];
    for sym in &order {
        let (pp, lots, now, dg) = by[sym];
        if pp.abs() < 1e-12 || now == 0.0 {
            continue;
        }
        let pts = room.max(0.0) / pp.abs();
        let long = pp > 0.0;
        let price = if long { now - pts } else { now + pts };
        let dd = dg.max(0) as usize;
        let pd = if pts >= 10.0 { dd.min(1) } else { dd };
        let t = format!("{sym} {} {}lot · {}{}pt({:.1}%) → {}", if long { "BUY" } else { "SELL" }, g(lots.abs()), if long { "▼" } else { "▲" },
                        fc(pts, pd, false), pts / now * 100.0, fc(price, dd, false));
        out.push((pp.abs(), t));
    }
    out.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    out.into_iter().take(3).map(|(_, t)| "   ".to_string() + &esc(&t)).collect()
}

fn pv_of(p: &Value, gs: &[(Vec<String>, Option<f64>)]) -> Option<f64> {
    let cs = num(p, "contract_size");
    if cs != 0.0 { Some(cs) } else { sym_pv(gs, p["symbol"].as_str().unwrap_or("")) }
}

fn positions_block(positions: &[Value], show: &Map<String, Value>, bal: f64, fx: &Fx, gs: &[(Vec<String>, Option<f64>)]) -> Vec<String> {
    if positions.is_empty() {
        return vec!["포지션 없음".into()];
    }
    let mut syms: Vec<String> = positions.iter().map(|p| p["symbol"].as_str().unwrap_or("").to_string()).collect();
    syms.sort();
    syms.dedup();
    let mut out: Vec<String> = vec![];
    let ty = |p: &Value| num(p, "type") as i64;
    for sym in syms {
        let ps: Vec<&Value> = positions.iter().filter(|p| p["symbol"].as_str().unwrap_or("") == sym).collect();
        let pv0 = sym_pv(gs, &sym);
        let pv = ps.iter().map(|p| num(p, "contract_size")).find(|x| *x != 0.0).or(pv0);
        let profit = fsum(ps.iter().map(|p| num(p, "profit") + num(p, "swap")));
        let mut sides = vec![];
        for (t, label) in [(0, "BUY"), (1, "SELL")] {
            let side: Vec<&&Value> = ps.iter().filter(|p| ty(p) == t).collect();
            if side.is_empty() {
                continue;
            }
            let vol = fsum(side.iter().map(|p| num(p, "volume")));
            let avg = if vol != 0.0 { fsum(side.iter().map(|p| num(p, "price_open") * num(p, "volume"))) / vol } else { 0.0 };
            let cur = num(side[0], "price_current");
            let mut pts = String::new();
            if cur != 0.0 && avg != 0.0 {
                let nd = digits(side[0]).min(2).max(0) as usize;
                pts = format!(" ({}pt)", fc(if t == 0 { cur - avg } else { avg - cur }, nd, true));
            }
            sides.push(format!("{label} {}lot @ {}{pts}", g(vol), ff(avg)));
        }
        if !out.is_empty() {
            out.push(String::new());
        }
        out.push(format!("<b>{}</b>  <b>{}</b>{}", esc(&sym), money(profit, fx), pct(profit, bal)));
        out.extend(sides.iter().map(|x| format!("   {x}")));
        // 구간매매 (magic 순서대로)
        let mut gorder: Vec<i64> = vec![];
        let mut grids: std::collections::HashMap<i64, Vec<&Value>> = Default::default();
        for p in &ps {
            if kind_of(p.get("magic")).is_some() {
                let m = p["magic"].as_i64().unwrap_or(0);
                if !grids.contains_key(&m) {
                    gorder.push(m);
                }
                grids.entry(m).or_default().push(p);
            }
        }
        if !grids.is_empty() && show.get("split").map(|x| truthy(Some(x))).unwrap_or(true) {
            let mine: Vec<&&Value> = ps.iter().filter(|p| kind_of(p.get("magic")).is_none()).collect();
            for mg in &gorder {
                let gp = &grids[mg];
                let gpl = fsum(gp.iter().map(|p| num(p, "profit") + num(p, "swap")));
                let k = kind_of(gp[0].get("magic")).unwrap();
                out.push(format!("   구간매매 {} {}개 {}lot  {}", if k == "ktr" { "KTR 거래" } else { "고정 랏 분할" }, gp.len(),
                                 ff(fsum(gp.iter().map(|p| num(p, "volume")))), money(gpl, fx)));
            }
            if !mine.is_empty() {
                out.push(format!("   직접 {}개 {}lot  {}", mine.len(), ff(fsum(mine.iter().map(|p| num(p, "volume")))),
                                 money(fsum(mine.iter().map(|p| num(p, "profit") + num(p, "swap"))), fx)));
            }
        }
        if let (Some(pv), true) = (pv, show.get("sltp").map(|x| truthy(Some(x))).unwrap_or(true)) {
            let both = { let mut s: Vec<i64> = ps.iter().map(|p| ty(p)).collect(); s.sort(); s.dedup(); s.len() > 1 };
            for (t, side_label) in [(0, "BUY"), (1, "SELL")] {
                let side: Vec<&&Value> = ps.iter().filter(|p| ty(p) == t).collect();
                if side.is_empty() {
                    continue;
                }
                let nd = digits(side[0]).min(2).max(0) as usize;
                let sg = if t == 0 { 1.0 } else { -1.0 };
                let vol = fsum(side.iter().map(|p| num(p, "volume")));
                let avg = if vol != 0.0 { fsum(side.iter().map(|p| num(p, "price_open") * num(p, "volume"))) / vol } else { 0.0 };
                let cur = num(side[0], "price_current");
                for (key, name) in [("sl", "SL"), ("tp", "TP")] {
                    let w: Vec<&&&Value> = side.iter().filter(|p| truthy(p.get(key)) && num(p, key) != 0.0).collect();
                    if w.is_empty() {
                        continue;
                    }
                    let wv = fsum(w.iter().map(|p| num(p, "volume")));
                    let lv = fsum(w.iter().map(|p| num(p, key) * num(p, "volume"))) / wv;
                    let mut keys: Vec<String> = w.iter().map(|p| format!("{:.6}", num(p, key))).collect();
                    keys.sort();
                    keys.dedup();
                    let same = keys.len() == 1;
                    let total = fsum(w.iter().map(|p| (num(p, key) - num(p, "price_open")) * sg * num(p, "volume") * pv));
                    let mut pts = format!("평단 {}pt", fc((lv - avg) * sg, nd, true));
                    if cur != 0.0 {
                        pts += &format!(" · 지금 {}pt", fc((lv - cur) * sg, nd, true));
                    }
                    let cnt = if w.len() != side.len() { format!(" ({}/{})", w.len(), side.len()) } else { String::new() };
                    let after = if bal > 0.0 { format!(" → 잔고 {}", ff(bal + total)) } else { String::new() };
                    out.push(format!("   {}{name} {}{} ({pts}) → {}{}{after}{cnt}", if both { format!("{side_label} ") } else { String::new() },
                                     if same { "" } else { "평균 " }, ff(lv), fs(total), pct(total, bal)));
                }
            }
        }
    }
    out
}

fn sltp_total_lines(positions: &[Value], bal: f64, fx: &Fx, gs: &[(Vec<String>, Option<f64>)]) -> Vec<String> {
    let mut groups: Vec<(String, i64)> = vec![];
    let (mut tot, mut cnt, mut miss, mut unknown) = ([0.0f64; 2], [0usize; 2], [0usize; 2], 0usize);
    for p in positions {
        let Some(pv) = pv_of(p, gs) else {
            unknown += 1;
            continue;
        };
        let sg = if num(p, "type") as i64 == 0 { 1.0 } else { -1.0 };
        for (i, k) in ["sl", "tp"].iter().enumerate() {
            if truthy(p.get(*k)) && num(p, k) != 0.0 {
                tot[i] += (num(p, k) - num(p, "price_open")) * sg * num(p, "volume") * pv;
                cnt[i] += 1;
                let gk = (p["symbol"].as_str().unwrap_or("").to_string(), num(p, "type") as i64);
                if !groups.contains(&gk) {
                    groups.push(gk);
                }
            } else {
                miss[i] += 1;
            }
        }
    }
    if groups.len() < 2 || (cnt[0] == 0 && cnt[1] == 0) {
        return vec![];
    }
    let mut out = vec![String::new(), "<b>전체 SL·TP시</b>".to_string()];
    for (i, name) in ["SL", "TP"].iter().enumerate() {
        if cnt[i] > 0 {
            let after = if bal > 0.0 { format!(" → 잔고 {}", ff(bal + tot[i])) } else { String::new() };
            out.push(format!("   {name} 모두 닿으면 <b>{}</b>{}{after}", sw(tot[i], fx), pct(tot[i], bal)));
        }
    }
    let mut notes = vec![];
    if cnt[0] > 0 && miss[0] > 0 {
        notes.push(format!("SL 없는 포지션 {}개는 빠짐 (손실 한도 없음)", miss[0]));
    } else if cnt[0] == 0 {
        notes.push("SL 걸린 포지션 없음".to_string());
    }
    if cnt[1] > 0 && miss[1] > 0 {
        notes.push(format!("TP 없는 {}개 빠짐", miss[1]));
    }
    if unknown > 0 {
        notes.push(format!("계산 못 한 {unknown}개"));
    }
    if !notes.is_empty() {
        out.push(format!("{}{}", if miss[0] > 0 { "   ⚠️ " } else { "   " }, notes.join(" · ")));
    }
    out
}

/// SL/TP 가 포지션마다 제각각인가 (services/sltp.py ref_levels(ps, 10**18) 의 need_sl or need_tp)
fn mixed(ps: &[&Value]) -> bool {
    if ps.len() <= 1 {
        return false;
    }
    let pick = |key: &str| -> f64 {
        let mut opts: Vec<(f64, String, usize, i64)> = vec![];   // (값, 열쇠, 개수, 고친 때)
        for p in ps {
            let v = num(p, key);
            let k = format!("{:.10}", v);
            let r: f64 = k.parse().unwrap_or(0.0);
            if r == 0.0 {
                continue;
            }
            let ch = num(p, &format!("{key}_changed")).trunc() as i64;
            match opts.iter_mut().find(|o| o.1 == k) {
                Some(o) => { o.2 += 1; o.3 = o.3.max(ch); }
                None => opts.push((r, k, 1, ch)),
            }
        }
        let mut best: Option<&(f64, String, usize, i64)> = None;
        for o in &opts {
            if best.map(|b| (o.3, o.2) > (b.3, b.2)).unwrap_or(true) {
                best = Some(o);
            }
        }
        best.map(|b| b.0).unwrap_or(0.0)
    };
    let (sl, tp) = (pick("sl"), pick("tp"));
    ps.iter().any(|p| sl != 0.0 && (num(p, "sl") - sl).abs() > 1e-9) || ps.iter().any(|p| tp != 0.0 && (num(p, "tp") - tp).abs() > 1e-9)
}

/// 재료 → (글, 버튼)
///   inp: {now, show, fx, settings, accounts: [{id, number, name, lock, ea, info, positions, withdraw}], oneway, bob}
pub fn render(inp: &Value) -> (String, Value) {
    let show = inp["show"].as_object().cloned().unwrap_or_default();
    let sh = |k: &str| show.get(k).map(|x| truthy(Some(x))).unwrap_or(true);
    let st = &inp["settings"];
    let gs = groups(st);
    let fxv = &inp["fx"];
    let fx = Fx {
        rate: fxv.get("rate").and_then(|x| x.as_f64()).filter(|r| *r != 0.0),
        krw: truthy(fxv.get("krw")),
        bal: truthy(fxv.get("krw_balance")),
        sltp_raw: fxv.get("krw_sltp").map(|x| truthy(Some(x))).unwrap_or(true),
    };
    let accounts = inp["accounts"].as_array().cloned().unwrap_or_default();
    let mut blocks = vec![];
    let mut groups_btn: Vec<(i64, String, String, i64, Value, usize, bool)> = vec![];
    let mut locked: Vec<(i64, String)> = vec![];
    for a in &accounts {
        let aid = a["id"].as_i64().unwrap_or(0);
        let number = match &a["number"] { Value::String(s) => s.clone(), v => v.to_string() };
        let l = &a["lock"];
        if truthy(l.get("locked")) && l.get("reason").and_then(|x| x.as_str()) != Some("manual") {
            locked.push((aid, number.clone()));
        }
        let mut lines = vec![format!("<b>{}</b>  {}", esc(a["name"].as_str().unwrap_or("")), lock_line(l))];
        if let Some(e) = a["ea"].as_str() {
            if sh("ea") && !e.is_empty() {
                lines.push(e.to_string());
            }
        }
        let info = &a["info"];
        if !info.is_object() {
            lines.push("MT5 연결 안 됨 (워커가 꺼져 있거나 시작 중)".into());
            blocks.push(lines);
            continue;
        }
        let positions = a["positions"].as_array().cloned().unwrap_or_default();
        let (eq, margin) = (num(info, "equity"), num(info, "margin"));
        let util = if eq > 0.0 { margin / eq * 100.0 } else { 0.0 };
        let bal = num(info, "balance");
        if sh("equity") {
            let pl = num(info, "profit");
            let mut pc = vec![];
            if bal > 0.0 {
                pc.push(format!("잔고 {}%", fp(pl / bal * 100.0, 1)));
            }
            if margin > 0.0 && pl != 0.0 {
                pc.push(format!("증거금 {}%", fp(pl / margin * 100.0, 0)));
            }
            lines.push(format!("평가금 {}{} · 손익 <b>{}</b>{}{}", ff(eq), fx.bal_suffix(eq), fs(pl), fx.suffix(pl, true),
                               if pc.is_empty() { String::new() } else { format!(" ({})", pc.join(" · ")) }));
        }
        if sh("margin") {
            lines.push(margin_line(util, info));
        }
        if sh("withdraw") {
            if let Some(w) = a["withdraw"].as_str() {
                if !w.is_empty() {
                    lines.push(w.to_string());
                }
            }
        }
        if sh("liq") {
            let lq = liq_lines(info, &positions);
            if !lq.is_empty() {
                lines.push(String::new());
                lines.push("<b>강제청산까지</b>".into());
                lines.extend(lq);
            }
        }
        if sh("positions") {
            lines.push(String::new());
            lines.extend(positions_block(&positions, &show, bal, &fx, &gs));
            if sh("sltp") {
                lines.extend(sltp_total_lines(&positions, bal, &fx, &gs));
            }
        }
        let mut keys: Vec<(String, i64)> = positions.iter().map(|p| (p["symbol"].as_str().unwrap_or("").to_string(), num(p, "type") as i64)).collect();
        keys.sort();
        keys.dedup();
        for (sym, typ) in keys {
            let ps: Vec<&Value> = positions.iter().filter(|p| p["symbol"].as_str().unwrap_or("") == sym && num(p, "type") as i64 == typ).collect();
            groups_btn.push((aid, number.clone(), sym, typ, ps[0]["ticket"].clone(), ps.len(), mixed(&ps)));
        }
        blocks.push(lines);
    }
    let sep = "\n━━━━━━━━━━━━━━\n";
    let mut body = blocks.iter().map(|b| b.join("\n")).collect::<Vec<_>>().join(sep);
    if body.is_empty() {
        body = "잠금을 켠 계좌가 없습니다.".into();
    }
    let lines_of = |k: &str| -> Vec<String> { inp[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default() };
    let ow = if sh("oneway") { lines_of("oneway") } else { vec![] };
    if !ow.is_empty() {
        body = format!("<b>원웨이 진행 중</b>\n{}\n{sep}{body}", ow.join("\n"));
    }
    let bob = if sh("bob") { lines_of("bob") } else { vec![] };
    if !bob.is_empty() {
        body = format!("<b>돌파캔들(BOB)</b>\n{}\n{sep}{body}", bob.join("\n"));
    }
    let text = format!("<b>TraderOS 실시간</b> · {}\n\n{body}", inp["now"].as_str().unwrap_or(""));
    // 버튼 (_markup)
    // Python 은 계좌들을 함께 물어 먼저 끝난 계좌의 버튼부터 넣음 - 그 순서(group_order)가 오면 맞춤
    if let Some(ord) = inp["group_order"].as_array() {
        let ord: Vec<i64> = ord.iter().filter_map(|x| x.as_i64()).collect();
        groups_btn.sort_by_key(|g| ord.iter().position(|x| *x == g.0).unwrap_or(usize::MAX));
    }
    let pos_groups = if sh("buttons") { groups_btn } else { vec![] };
    let mut rows: Vec<Value> = locked.iter().map(|(aid, num)| json!([{"text": format!("🔓 {num} 잠금 풀기"), "callback_data": format!("unlock:{aid}")}])).collect();
    let mut accs: Vec<i64> = pos_groups.iter().map(|x| x.0).collect();
    accs.sort();
    accs.dedup();
    let many = accs.len() > 1;
    for (aid, num_, sym, typ, ticket, n, mx) in pos_groups.iter().take(6) {
        let tk = match ticket { Value::Number(x) => x.to_string(), Value::String(s) => s.clone(), v => v.to_string() };
        let key = format!("a:{aid}:{tk}");
        let tail4: String = { let c: Vec<char> = num_.chars().collect(); c[c.len().saturating_sub(4)..].iter().collect() };
        let who = (if many { format!("{tail4} ") } else { String::new() }) + &format!("{sym} {}", if *typ == 0 { "BUY" } else { "SELL" })
            + &(if *n > 1 { format!(" {n}개") } else { String::new() });
        let label: String = format!("🛑 SL · {who}").chars().take(40).collect();
        let mut row = vec![json!({"text": label, "callback_data": format!("pos:sl:{key}")}),
                           json!({"text": "🎯 TP", "callback_data": format!("pos:tp:{key}")}),
                           json!({"text": "⚖️ 본절", "callback_data": format!("pos:be:{key}")})];
        if *mx {
            row.push(json!({"text": "📋 맞추기", "callback_data": format!("pos:sameall:{aid}:{tk}")}));
        }
        rows.push(Value::Array(row));
    }
    let mut last = vec![json!({"text": "🔄 새로고침", "callback_data": "live:refresh"})];
    if truthy(st.get("telegram").and_then(|t| t.get("live_grid_button"))) {
        last.push(json!({"text": "🧱 구간매매", "callback_data": "gw:new"}));
    }
    last.push(json!({"text": "🔁 MT5", "callback_data": "mt5:ask"}));
    last.push(json!({"text": "⚙️ 표시", "callback_data": "lv:menu"}));
    last.push(json!({"text": "🔒", "callback_data": "lk:menu"}));
    rows.push(Value::Array(last));
    (text, json!({"inline_keyboard": rows}))
}

/// 📊 Rust 가 재료를 직접 모아 글 · 버튼을 만듦 (GET /rs/live/build)
///   계좌 (DB · 잠금을 켠 계좌) → 워커에게 계좌 정보 · 포지션 (계좌마다 함께 · 5초) → Python 에게 잠금 · EA · 출금 · 원웨이 · BOB
pub async fn build(data: &std::path::Path, http: &reqwest::Client, py: &str) -> Result<Value, String> {
    let st: Value = match std::fs::read(data.join("settings.json")) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| e.to_string())?,
        Err(_) => Value::Null,
    };
    let dbp = data.join("traderos.db");
    let accs: Vec<(i64, Value, Option<String>)> = tokio::task::spawn_blocking(move || -> Result<_, String> {
        let c = rusqlite::Connection::open_with_flags(&dbp, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|e| e.to_string())?;
        let mut q = c.prepare("SELECT id, account_number, label FROM accounts WHERE lock_enabled = 1 ORDER BY id").map_err(|e| e.to_string())?;
        let rows = q.query_map([], |r| {
            let n: rusqlite::types::Value = r.get(1)?;
            let n = match n { rusqlite::types::Value::Integer(i) => json!(i), rusqlite::types::Value::Text(t) => json!(t), rusqlite::types::Value::Real(f) => json!(f), _ => Value::Null };
            Ok((r.get::<_, i64>(0)?, n, r.get::<_, Option<String>>(2)?))
        }).map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
    }).await.map_err(|e| e.to_string())??;
    // 워커 (계좌마다 함께)
    let futs = accs.iter().map(|(id, _, _)| {
        let http = http.clone();
        let id = *id;
        async move {
            let get = |p: &'static str| {
                let http = http.clone();
                async move {
                    let url = format!("http://127.0.0.1:{}{p}", crate::WORKER_PORT_BASE + id);
                    let r = tokio::time::timeout(std::time::Duration::from_secs(5), http.get(url).send()).await.map_err(|_| ())?.map_err(|_| ())?;
                    if !r.status().is_success() {
                        return Err(());
                    }
                    r.json::<Value>().await.map_err(|_| ())
                }
            };
            let (a, b) = tokio::join!(get("/account-info"), get("/positions-all"));
            match (a, b) {
                (Ok(i), Ok(p)) if p.is_array() => Some((i, p)),
                _ => None,
            }
        }
    });
    let got: Vec<Option<(Value, Value)>> = futures_join(futs).await;
    let mut allpos: Vec<Value> = vec![];
    let mut connected = vec![];
    let mut by_acc = Map::new();
    for ((id, _, _), g) in accs.iter().zip(&got) {
        if let Some((info, p)) = g {
            allpos.extend(p.as_array().unwrap().iter().cloned());
            connected.push(id.to_string());
            by_acc.insert(id.to_string(), p.clone());
            for x in p.as_array().unwrap() {
                crate::syms::remember(&st, x["symbol"].as_str().unwrap_or(""));
            }
            crate::equity::observe(*id, info);
            crate::tn::observe(*id, p);         // SL/TP 를 언제 고쳤는지 (services/sltp.observe 와 같게 - 체결 알림의 '같은 SL/TP 걸기')
        }
    }
    let ids: Vec<i64> = accs.iter().map(|a| a.0).collect();
    let py_ex: Result<Value, String> = async {
        if crate::nopy() {
            return Err("Python 없이 켬".to_string());       // 바로 Rust 것으로 (아래 extras_local)
        }
        http.post(format!("{py}/internal/live-extras")).json(&json!({"accounts": ids, "connected": connected, "positions": allpos, "by_account": by_acc}))
            .timeout(std::time::Duration::from_secs(15)).send().await.map_err(|e| e.to_string())?
            .error_for_status().map_err(|e| e.to_string())?.json::<Value>().await.map_err(|e| e.to_string())
    }.await;
    let ex: Value = match py_ex {
        Ok(v) => v,
        // 🦀 Python 이 없으면 Rust 가 직접 (잠금 상태 · EA 버전 줄 · 오늘 출금 가능) - data/rust_live_local.on 일 때만
        Err(e) if data.join("rust_live_local.on").exists() => extras_local(data, http, &st, &ids, &connected).await.ok_or(e)?,
        Err(e) => return Err(e),
    };
    let saved = st.get("live_show").cloned().unwrap_or(Value::Null);
    let parts = ["oneway", "bob", "ea", "equity", "margin", "withdraw", "liq", "positions", "split", "sltp", "buttons"];
    let mut show = Map::new();
    for k in parts {
        show.insert(k.into(), json!(match saved.get(k) { Some(v) => truthy(Some(v)), None => true }));
    }
    let disp = &st["display"];
    let rate = crate::fx::rate().map(|x| x.0);
    let accounts: Vec<Value> = accs.iter().zip(got).map(|((id, n, label), g)| {
        let ns = match n { Value::String(s) => s.clone(), v => v.to_string() };
        let name = match label { Some(l) if !l.is_empty() => format!("{l} · {ns}"), _ => ns };
        let k = id.to_string();
        let (info, pos) = match g { Some((i, p)) => (i, p), None => (Value::Null, json!([])) };
        json!({"id": id, "number": n, "name": name, "lock": ex["locks"][&k], "ea": ex["ea"][&k], "info": info, "positions": pos, "withdraw": ex["withdraw"][&k]})
    }).collect();
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) + 9 * 3600;
    let s = t.rem_euclid(86_400);
    let inp = json!({
        "now": format!("{:02}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60),
        "show": show, "accounts": accounts,
        "oneway": if crate::ow::RUNNING.load(std::sync::atomic::Ordering::SeqCst) { json!(if show["oneway"] == json!(true) { crate::ow::live_lines(&st, &allpos) } else { vec![] }) } else { ex["oneway"].clone() },
        "bob": if crate::bob::RUNNING.load(std::sync::atomic::Ordering::SeqCst) { json!(if show["bob"] == json!(true) { crate::bob::live_lines() } else { vec![] }) } else { ex["bob"].clone() },
        "fx": {"rate": rate, "krw": truthy(disp.get("krw")), "krw_balance": truthy(disp.get("krw_balance")),
               "krw_sltp": disp.get("krw_sltp").map(|v| truthy(Some(v))).unwrap_or(true)},
        "settings": {"symbols": st.get("symbols").cloned().unwrap_or(Value::Null), "telegram": {"live_grid_button": st["telegram"].get("live_grid_button").cloned().unwrap_or(json!(false))}},
    });
    let (text, markup) = render(&inp);
    let locked: Vec<Value> = inp["accounts"].as_array().unwrap().iter()
        .filter(|a| truthy(a["lock"].get("locked")) && a["lock"].get("reason").and_then(|x| x.as_str()) != Some("manual"))
        .map(|a| json!([a["id"], a["number"]])).collect();
    Ok(json!({"text": text, "markup": markup, "locked": locked}))
}

async fn futures_join<F: std::future::Future>(fs: impl Iterator<Item = F>) -> Vec<F::Output> {
    let hs: Vec<_> = fs.map(|f| Box::pin(f)).collect();
    let mut out = Vec::with_capacity(hs.len());
    // 함께 돌리기 (tokio::join! 은 개수가 정해져 있어야 해서)
    let mut set = Vec::new();
    for h in hs {
        set.push(h);
    }
    let res = join_all(set).await;
    out.extend(res);
    out
}

async fn join_all<F: std::future::Future + Unpin>(mut v: Vec<F>) -> Vec<F::Output> {
    use std::task::Poll;
    let mut done: Vec<Option<F::Output>> = (0..v.len()).map(|_| None).collect();
    std::future::poll_fn(move |cx| {
        let mut all = true;
        for (i, f) in v.iter_mut().enumerate() {
            if done[i].is_none() {
                match std::pin::Pin::new(f).poll(cx) {
                    Poll::Ready(x) => done[i] = Some(x),
                    Poll::Pending => all = false,
                }
            }
        }
        if all { Poll::Ready(done.iter_mut().map(|x| x.take().unwrap()).collect()) } else { Poll::Pending }
    }).await
}
