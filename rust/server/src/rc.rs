//! 📝 근거방 · 📈 체결 차트 - 체결 알림을 보낸 뒤 (api/trade.py _post_reason_chart · _chart_ctx,
//!   services/reason_room.py post_trade · services/trade_chart.py data · _spec · send_with_text · post 그대로)
//!   그림은 src/chart.rs spec_png · 시간봉 버튼(tc:)을 누르면 다시 그리는 건 Python (data/trade_chart.json 을 같이 씀)
//!   끄려면 data/rust_reason.off → Python (/internal/reason-chart)

use crate::live::fsum;
use crate::tn::Item;
use serde_json::{json, Map, Value};
use std::path::Path;

const TF: [(&str, &str, i64); 7] = [("2m", "M2", 2), ("3m", "M3", 3), ("5m", "M5", 5), ("10m", "M10", 10), ("1h", "H1", 60), ("2h", "H2", 120), ("4h", "H4", 240)];
const BG: &str = "#141414";
const FILL: &str = "#1C262F";
const UP: &str = "#00FF00";
const DN: &str = "#F23645";
const BARS: i64 = 100;
const WARM: i64 = 130;
const KEEP: usize = 300;
const MAX_ZONES: usize = 5;
const BOX_MAX: usize = 3;
const LEGEND: &str = "형광녹색 20이평 · 흰색 볼린저(20,2 · 안쪽 채움) · 빨강 볼린저(4,4 시가) · 주황 120이평 · 회색 매물대 · 점선 박스 시가박스";

fn tf_of(t: &str) -> Option<(&'static str, i64)> {
    TF.iter().find(|x| x.0 == t).map(|x| (x.1, x.2))
}

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn sess_col(sid: &str) -> &'static str {
    match sid { "asia" => "#7E8CE0", "euro" => "#66BB6A", "us" => "#26C6DA", _ => "#9E9E9E" }
}

/// trade_chart.cfg - (켜짐, 시간봉들)
fn cfg(st: &Value) -> (bool, Vec<String>) {
    let mut c = Map::new();
    c.insert("on".into(), json!(true));
    c.insert("tfs".into(), json!(["5m", "1h"]));
    if let Some(Value::Object(m)) = st.get("trade_chart").filter(|v| crate::pyfmt::truthy(Some(v))) {
        for (k, v) in m {
            c.insert(k.clone(), v.clone());
        }
    }
    let on = crate::pyfmt::truthy(c.get("on"));
    let mut tfs: Vec<String> = match c.get("tfs") {
        Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str()).filter(|t| tf_of(t).is_some()).map(String::from).take(3).collect(),
        _ => vec![],
    };
    if tfs.is_empty() {
        tfs = vec!["5m".into(), "1h".into()];
    }
    (on, tfs)
}

fn wanted(st: &Value, kind: &str) -> bool {
    cfg(st).0 && crate::notify::level_of(st, Some(kind)).as_deref() != Some("off")
}

fn label(st: &Value, symbol: &str) -> String {
    let Some(g) = crate::syms::group_of(st, symbol) else { return symbol.to_string() };
    let x = crate::zn::group_info(st, &g);
    let name = ["label", "name"].iter().filter_map(|k| x.get(*k)).find(|v| crate::pyfmt::truthy(Some(v))).map(crate::settings::py_str).unwrap_or(g);
    name.chars().filter(|&ch| { let o = ch as u32; !((0x2600..0x2800).contains(&o) || o >= 0x1F000 || o == 0xFE0F) }).collect::<String>().trim().to_string()
}

fn p(v: f64, d: usize) -> String {
    crate::live::fc(v, d, false)
}

// ── 봉 ──
#[derive(Clone)]
struct Bar {
    t: i64,
    o: f64,
    h: f64,
    l: f64,
    c: f64,
}

fn fl(v: Option<&Value>) -> Option<f64> {
    match crate::pyfmt::float(v?) { Some(Ok(x)) => Some(x), _ => None }
}

async fn rates(http: &reqwest::Client, aid: i64, symbol: &str, tf: &str, t0: f64, t1: f64) -> Result<Vec<Bar>, ()> {
    let code = tf_of(tf).ok_or(())?.0;
    let url = format!("http://127.0.0.1:{}/rates", crate::WORKER_PORT_BASE + aid);
    let r = http.get(url).query(&[("symbol", symbol), ("timeframe", code), ("from_ts", &crate::sess::iso_utc(t0)), ("to_ts", &crate::sess::iso_utc(t1))])
        .timeout(std::time::Duration::from_secs(20)).send().await.map_err(|_| ())?;
    if !r.status().is_success() {
        return Err(());
    }
    let v: Value = r.json().await.map_err(|_| ())?;
    let mut out = vec![];
    for row in v.as_array().ok_or(())? {
        let c = match row.get("close") { Some(x) if crate::pyfmt::truthy(Some(x)) => fl(Some(x)).ok_or(())?, _ => 0.0 };
        if c == 0.0 {
            continue;
        }
        let t = match crate::pyfmt::int(row.get("time").ok_or(())?) { Some(Ok(i)) => i, _ => return Err(()) };
        let o = match row.get("open") { Some(x) if crate::pyfmt::truthy(Some(x)) => fl(Some(x)).ok_or(())?, _ => 0.0 };
        out.push(Bar { t, o: if o != 0.0 { o } else { c }, h: fl(row.get("high")).ok_or(())?, l: fl(row.get("low")).ok_or(())?, c });
    }
    out.sort_by_key(|b| b.t);
    Ok(out)
}

#[derive(Clone, Default)]
struct Ind {
    ma20: Option<f64>,
    u20: Option<f64>,
    l20: Option<f64>,
    u4: Option<f64>,
    l4: Option<f64>,
    ma120: Option<f64>,
}

fn sma(xs: &[f64], n: usize, i: usize) -> Option<f64> {
    if i + 1 >= n { Some(fsum(xs[i + 1 - n..=i].iter().copied()) / n as f64) } else { None }
}

fn bb(xs: &[f64], n: usize, k: f64, i: usize) -> Option<(f64, f64, f64)> {
    if i + 1 < n {
        return None;
    }
    let w = &xs[i + 1 - n..=i];
    let m = fsum(w.iter().copied()) / n as f64;
    let sd = (fsum(w.iter().map(|x| (x - m) * (x - m))) / n as f64).powf(0.5);
    Some((m, m + k * sd, m - k * sd))
}

struct D {
    bars: Vec<Bar>,
    ind: Vec<Ind>,
    boxes: Vec<(String, String, i64, f64, f64)>,
    zones: Vec<(String, f64, f64)>,
}

/// _sessions - 그 사이에 시작한 장 [(장, 시작)] 최근 것부터
fn sessions(t0: f64, t1: f64) -> Vec<(&'static str, i64)> {
    let mut out = vec![];
    for (sid, _, _, _) in crate::sess::SESSIONS {
        let mut t = t1;
        for _ in 0..12 {
            let Some(o) = crate::sess::session_open(sid, t) else { break };
            if (o as f64) < t0 {
                break;
            }
            out.push((sid, o));
            t = (o - 1) as f64;
        }
    }
    out.sort_by(|a, b| b.1.cmp(&a.1));
    out
}

fn window(ctx: &Value, sec: f64, now: f64) -> (f64, f64) {
    let t_in = ctx["entry"][0].as_f64().unwrap_or(0.0);
    let t_last = ctx.get("exit").and_then(|e| e[0].as_f64()).filter(|x| *x != 0.0).unwrap_or(t_in);
    let end = now.min(t_last + (BARS / 8).max(3) as f64 * sec);
    let mut start = end - BARS as f64 * sec;
    if t_in - 8.0 * sec < start {
        start = t_in - 8.0 * sec;
    }
    (start, end)
}

async fn data(st: &Value, data_dir: &Path, http: &reqwest::Client, ctx: &Value, tf: &str) -> Result<Option<D>, ()> {
    let now = now_s();
    let sec = (tf_of(tf).ok_or(())?.1 * 60) as f64;
    let (start, end) = window(ctx, sec, now);
    let back = ((WARM + BARS) as f64) * sec * 2.0 + 4.0 * 86400.0;
    let aid = ctx["aid"].as_i64().ok_or(())?;
    let sym = ctx["symbol"].as_str().ok_or(())?;
    let mut raw = rates(http, aid, sym, tf, start - back, end + sec).await?;
    raw.retain(|b| (b.t as f64) <= end);
    if raw.len() < 20 {
        return Ok(None);
    }
    let t_in = ctx["entry"][0].as_f64().unwrap_or(0.0);
    let k_in = raw.iter().position(|b| b.t as f64 + sec > t_in).unwrap_or(raw.len() - 1) as i64;
    let len = raw.len() as i64;
    let mut first = 0.max((len - BARS).min(k_in - 8));
    if len - first > BARS * 3 {
        first = len - BARS * 3;
    }
    let first = first as usize;
    let cl: Vec<f64> = raw.iter().map(|b| b.c).collect();
    let op: Vec<f64> = raw.iter().map(|b| b.o).collect();
    let mut ind = vec![];
    for i in first..raw.len() {
        let b20 = bb(&cl, 20, 2.0, i);
        let b4 = bb(&op, 4, 4.0, i);
        ind.push(Ind { ma20: b20.map(|x| x.0), u20: b20.map(|x| x.1), l20: b20.map(|x| x.2), u4: b4.map(|x| x.1), l4: b4.map(|x| x.2), ma120: sma(&cl, 120, i) });
    }
    let bars: Vec<Bar> = raw[first..].to_vec();
    let mut boxes = vec![];
    let ss: Vec<_> = sessions((bars[0].t - 3600) as f64, bars[bars.len() - 1].t as f64 + sec).into_iter().take(BOX_MAX).collect();
    if !ss.is_empty() {
        let hi_o = ss.iter().map(|x| x.1).max().unwrap();
        if let Ok(h1) = rates(http, aid, sym, "1h", (ss[ss.len() - 1].1 - 7200) as f64, (hi_o + 7200) as f64).await {
            for (sid, o) in &ss {
                if let Some(b) = h1.iter().find(|c| c.t <= *o && *o < c.t + 3600) {
                    if (b.t + 3600) as f64 <= now + 60.0 {
                        boxes.push((sid.to_string(), crate::sess::session_name(sid).to_string(), b.t, b.h, b.l));
                    }
                }
            }
        }
    }
    let mut zones = vec![];
    if let Some(g) = crate::syms::group_of(st, sym) {
        let days = crate::zn::zones_days(data_dir);
        if let Ok(Ok(r)) = tokio::time::timeout(std::time::Duration::from_secs(25), crate::zn::compute(http, aid, &g, now, days, false)).await {
            zones.extend(crate::zn::entry_zones(&r));
            for z in &r.zones {
                zones.push(("매물대".to_string(), z.lo, z.hi));
            }
        }
    }
    Ok(Some(D { bars, ind, boxes, zones }))
}

fn idx(bars: &[Bar], ts: f64) -> Option<f64> {
    if bars.is_empty() || ts < bars[0].t as f64 {
        return None;
    }
    (0..bars.len()).rev().find(|&k| bars[k].t as f64 <= ts).map(|k| k as f64)
}

/// _spec - 그림 모양 목록 (src/chart.rs)
fn spec(ctx: &Value, tf: &str, d: &D) -> Value {
    let (bars, ind) = (&d.bars, &d.ind);
    let n = bars.len();
    let nf = n as f64;
    let mins = tf_of(tf).map(|x| x.1).unwrap_or(5);
    let dg = 2usize;
    let buy = ctx["side"].as_str().unwrap_or("").to_uppercase() == "BUY";
    let t_in = ctx["entry"][0].as_f64().unwrap_or(0.0);
    let p_in = ctx["entry"][1].as_f64().unwrap_or(0.0);
    let ex = ctx.get("exit").and_then(|e| Some((e[0].as_f64()?, e[1].as_f64()?)));
    let mut lo = bars.iter().map(|b| b.l).fold(f64::INFINITY, f64::min);
    let mut hi = bars.iter().map(|b| b.h).fold(f64::NEG_INFINITY, f64::max);
    for v in std::iter::once(p_in).chain(ex.map(|e| e.1)) {
        lo = lo.min(v);
        hi = hi.max(v);
    }
    let rng = if hi - lo != 0.0 { hi - lo } else { 1.0 };
    let mut far = vec![];
    let lv = |k: &str| ctx.get(k).and_then(|v| v.as_f64()).filter(|x| *x != 0.0);
    for (name, v) in [("SL", lv("sl")), ("TP", lv("tp"))] {
        if let Some(v) = v {
            if lo - rng * 0.35 <= v && v <= hi + rng * 0.35 {
                lo = lo.min(v);
                hi = hi.max(v);
            } else {
                far.push(format!("{name} {}", p(v, dg)));
            }
        }
    }
    let pad = (hi - lo) * 0.06;
    let (y0, y1) = (lo - pad, hi + pad);
    let gap = (y1 - y0) * 0.05;
    // (우선, x, y, 글, 색, 크기, 오른쪽, 굵게)
    let mut labels: Vec<(i32, f64, f64, String, String, f64, bool, bool)> = vec![];
    let rr = nf + 1.0;
    let mut it: Vec<Value> = vec![];
    let rf = ex.map(|e| e.1).unwrap_or(p_in);
    let mut zs: Vec<&(String, f64, f64)> = d.zones.iter().filter(|z| z.2 >= y0 && z.1 <= y1 && (z.2 - z.1) <= (y1 - y0) * 0.3).collect();
    zs.sort_by(|a, b| {
        let ka = (rf - a.1).abs().min((rf - a.2).abs());
        let kb = (rf - b.1).abs().min((rf - b.2).abs());
        ka.partial_cmp(&kb).unwrap_or(std::cmp::Ordering::Equal)
    });
    for (name, zlo, zhi) in zs.into_iter().take(MAX_ZONES) {
        it.push(json!({"type": "band", "lo": zlo, "hi": zlo + (zhi - zlo).max(rng * 0.004), "x0": -1, "x1": n + 1, "color": "#9E9E9E", "alpha": 0.13}));
        let ly = zhi.min(y1 - (y1 - y0) * 0.04);
        if ly > zlo.max(y0) {
            labels.push((6, 0.0, ly, format!("{name} {}~{}", p(*zlo, dg), p(*zhi, dg)), "#C8CBD2".into(), 12.0, false, false));
        }
    }
    for (sid, name, t0, bhi, blo) in &d.boxes {
        let x0 = idx(bars, *t0 as f64).unwrap_or(-1.0);
        let w = (nf + 1.0 - x0).min((60.0 / mins as f64 * 8.0).max(3.0));
        let col = sess_col(sid);
        it.push(json!({"type": "box", "x0": x0 - 0.4, "w": w, "lo": blo, "hi": bhi, "color": col, "alpha": 0.10,
                       "edge": col, "edge_alpha": 0.10, "edge_width": 1.2, "edge_dash": "--"}));
        if y0 <= *bhi && *bhi <= y1 - (y1 - y0) * 0.04 {
            labels.push((5, x0.max(0.0), *bhi, format!("{name} 시가박스"), col.into(), 12.0, false, false));
        }
    }
    let pts: Vec<usize> = (0..n).filter(|&x| ind[x].u20.is_some()).collect();
    if !pts.is_empty() {
        it.push(json!({"type": "fill", "xs": pts, "lo": pts.iter().map(|&x| ind[x].l20).collect::<Vec<_>>(),
                       "hi": pts.iter().map(|&x| ind[x].u20).collect::<Vec<_>>(), "color": FILL}));
    }
    let lines: [(fn(&Ind) -> Option<f64>, &str, f64, f64); 6] = [
        (|i| i.u20, "#FFFFFF", 1.1, 0.85), (|i| i.l20, "#FFFFFF", 1.1, 0.85), (|i| i.u4, DN, 1.2, 1.0),
        (|i| i.l4, DN, 1.2, 1.0), (|i| i.ma20, "#39FF14", 2.0, 1.0), (|i| i.ma120, "#FF9800", 2.6, 1.0),
    ];
    for (f, col, lw, alpha) in lines {
        let ps: Vec<Value> = (0..n).filter_map(|x| f(&ind[x]).map(|v| json!([x, v]))).collect();
        if !ps.is_empty() {
            it.push(json!({"type": "poly", "pts": ps, "color": col, "width": lw, "alpha": alpha}));
        }
    }
    let bars_at = it.len();
    for (name, v, col) in [("SL", ctx.get("sl").and_then(|v| v.as_f64()), "#F23645"), ("TP", ctx.get("tp").and_then(|v| v.as_f64()), UP)] {
        if let Some(v) = v.filter(|x| *x != 0.0) {
            if y0 <= v && v <= y1 {
                it.push(json!({"type": "hline", "y": v, "color": col, "width": 1.4, "dash": "--"}));
                labels.push((3, rr, v, format!("{name} {}", p(v, dg)), col.into(), 14.0, true, true));
            }
        }
    }
    let xi = idx(bars, t_in);
    let cin = if buy { UP } else { DN };
    it.push(json!({"type": "hline", "y": p_in, "color": cin, "width": 0.9, "dash": ":", "alpha": 0.9}));
    labels.push((1, rr, p_in, format!("진입 {}", p(p_in, dg)), cin.into(), 15.0, true, true));
    let mut marks = vec![];
    if let Some(xi) = xi {
        marks.push(json!({"type": "marker", "x": xi, "y": p_in, "shape": if buy { "^" } else { "v" }, "r": 13, "color": cin, "edge": "#FFFFFF", "edge_width": 1.2}));
    }
    if let Some((te, pe)) = ex {
        let xe = idx(bars, te).unwrap_or(nf - 1.0);
        if let Some(xi) = xi {
            it.push(json!({"type": "seg", "x0": xi, "y0": p_in, "x1": xe, "y1": pe, "color": "#FFFFFF", "width": 1.0, "dash": ":", "alpha": 0.7}));
        }
        marks.push(json!({"type": "marker", "x": xe, "y": pe, "shape": "X", "r": 11, "color": "#FFFFFF", "edge": BG, "edge_width": 1.0}));
        if (pe - p_in).abs() < gap {
            labels.retain(|z| z.0 != 1);
            labels.push((1, rr, (p_in + pe) / 2.0, format!("진입 {}\n청산 {}", p(p_in, dg), p(pe, dg)), "#FFFFFF".into(), 14.0, true, true));
        } else {
            labels.push((2, rr, pe, format!("청산 {}", p(pe, dg)), "#FFFFFF".into(), 15.0, true, true));
        }
    }
    it.extend(marks);
    labels.sort_by_key(|z| z.0);
    let mut put: Vec<(bool, f64, usize)> = vec![];
    for (_, x, y, txt, col, size, right, bold) in labels {
        let k = txt.matches('\n').count() + 1;
        if put.iter().any(|(r2, u, kk)| (*r2 == right || x > nf * 0.6) && (y - u).abs() < gap * (k + kk) as f64 / 2.0) {
            continue;
        }
        put.push((right, y, k));
        if y0 <= y && y <= y1 {
            it.push(json!({"type": "text", "x": x, "y": y, "s": txt, "color": col, "size": size, "bold": bold,
                           "va": if right { "center" } else { "bottom" }, "bg": BG, "bg_alpha": 0.8, "clip": true}));
        }
    }
    if !far.is_empty() {
        it.push(json!({"type": "atext", "x": 0.99, "y": 1.01, "s": format!("{} (화면 밖)", far.join(" · ")), "ha": "right", "color": "#B2B5BE", "size": 12}));
    }
    let lab = ctx.get("label").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).or(ctx["symbol"].as_str()).unwrap_or("");
    let title = format!("{lab} {} {} · {tf}", if buy { "매수" } else { "매도" }, if ex.is_some() { "청산" } else { "진입" });
    json!({"bg": BG, "xlim": [-1, nf + nf * 0.2], "ylim": [y0, y1], "up": UP, "dn": DN,
           "bars": bars.iter().map(|b| json!({"t": b.t, "o": b.o, "h": b.h, "l": b.l, "c": b.c})).collect::<Vec<_>>(),
           "bar_min": rng * 0.002, "wick": 1.0, "bars_at": bars_at, "items": it,
           "xticks": {"step": (n / 6).max(1), "fmt": if mins < 60 { "%H:%M" } else { "%m/%d %H시" }, "size": 13},
           "ytick_size": 14, "title": {"text": title, "size": 20}})
}

/// image - 시간봉마다 한 칸 · 위아래로 합친 그림 한 장
async fn image(st: &Value, data_dir: &Path, http: &reqwest::Client, ctx: &Value, tfs: &[String]) -> Option<Vec<u8>> {
    let mut panels = vec![];
    for tf in tfs {
        if let Ok(Some(d)) = data(st, data_dir, http, ctx, tf).await {
            panels.push(spec(ctx, tf, &d));
        }
    }
    if panels.is_empty() {
        return None;
    }
    let v = json!({"w": 1100, "panel_h": 616, "bg": BG, "panels": panels});
    tokio::task::spawn_blocking(move || crate::chart::spec_png(&v)).await.ok().flatten()
}

fn caption(ctx: &Value, tfs: &[String]) -> String {
    let buy = ctx["side"].as_str().unwrap_or("").to_uppercase() == "BUY";
    let lab = ctx.get("label").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).or(ctx["symbol"].as_str()).unwrap_or("");
    format!("📈 {lab} {} {} · {}\n{LEGEND}", if buy { "매수" } else { "매도" }, if ctx.get("exit").is_some() { "청산" } else { "진입" }, tfs.join(" · "))
}

fn buttons(r: &str, tf: &str) -> Vec<Value> {
    let b: Vec<Value> = TF.iter().map(|(t, _, _)| json!({"text": if *t == tf { format!("· {t} ·") } else { t.to_string() }, "callback_data": format!("tc:{r}:{t}")})).collect();
    vec![Value::Array(b[..4].to_vec()), Value::Array(b[4..].to_vec())]
}

static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static FILE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// _remember - data/trade_chart.json 에 넣고 ref (8글자)
fn remember(data_dir: &Path, ctx: &Value) -> String {
    use sha2::Digest;
    let seed = format!("{}|{}|{}", now_s(), SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed), std::process::id());
    let h = sha2::Sha256::digest(seed.as_bytes());
    let r: String = h[..4].iter().map(|b| format!("{b:02x}")).collect();
    let _g = FILE.lock().unwrap();
    let path = data_dir.join("trade_chart.json");
    let mut d: Map<String, Value> = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()).and_then(|v: Value| v.as_object().cloned()).unwrap_or_default();
    let mut c = ctx.as_object().cloned().unwrap_or_default();
    c.insert("saved".into(), json!(now_s()));
    d.insert(r.clone(), Value::Object(c));
    if d.len() > KEEP {
        let mut ks: Vec<(String, f64)> = d.iter().map(|(k, v)| (k.clone(), v.get("saved").and_then(|x| x.as_f64()).unwrap_or(0.0))).collect();
        ks.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        for (k, _) in ks.into_iter().take(d.len() - KEEP) {
            d.remove(&k);
        }
    }
    let tmp = data_dir.join("trade_chart.json.tmp");
    let ok = std::fs::write(&tmp, serde_json::to_string(&Value::Object(d)).unwrap_or_default()).is_ok() && std::fs::rename(&tmp, &path).is_ok();
    if !ok {
        eprintln!("[rs 체결차트] 저장 실패");
    }
    r
}

/// _prep - 이름 · 시간봉 채움
fn prep(st: &Value, ctx: &Value) -> Value {
    let mut c = ctx.as_object().cloned().unwrap_or_default();
    let lab = c.get("label").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or_else(|| json!(label(st, ctx["symbol"].as_str().unwrap_or(""))));
    c.insert("label".into(), lab);
    let tfs = match c.get("tfs") { Some(Value::Array(a)) if !a.is_empty() => Value::Array(a.clone()), _ => json!(cfg(st).1) };
    c.insert("tfs".into(), tfs);
    Value::Object(c)
}

fn tfs_of(ctx: &Value) -> Vec<String> {
    ctx["tfs"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

struct Tg<'a> {
    data: &'a Path,
    http: &'a reqwest::Client,
    py: &'a str,
    st: &'a Value,
}

async fn photo(t: &Tg<'_>, cid: &str, png: &[u8], cap: &str, kb: &[Value]) -> bool {
    let nc = crate::notify::Ctx { data: t.data, http: t.http, py: t.py };
    let Some((_, token, _)) = crate::notify::tg(&nc) else { return false };
    if token.is_empty() || cid.is_empty() {
        return false;
    }
    let cap: String = cap.chars().take(1000).collect();
    crate::notify::send_photo_pub(&nc, &token, cid, &cap, png, &Value::Array(kb.to_vec()), true).await.0
}

/// send_with_text - 근거 글 + 그림 + 근거 버튼 + 시간봉 버튼 한 메시지 (글이 길면 false)
async fn send_with_text(t: &Tg<'_>, cid: &str, text: &str, tag_rows: &[Value], ctx: &Value) -> bool {
    if cid.is_empty() || text.chars().count() > 1000 {
        return false;
    }
    let ctx = prep(t.st, ctx);
    let tfs = tfs_of(&ctx);
    let Some(img) = image(t.st, t.data, t.http, &ctx, &tfs).await else { return false };
    let mut c = ctx.as_object().cloned().unwrap_or_default();
    c.insert("caption".into(), json!(text));
    c.insert("tag_rows".into(), json!(tag_rows));
    let r = remember(t.data, &Value::Object(c));
    let mut kb = tag_rows.to_vec();
    kb.extend(buttons(&r, tfs.first().map(|s| s.as_str()).unwrap_or("5m")));
    photo(t, cid, &img, text, &kb).await
}

/// post - 그림만 (근거방이 없거나 글이 길 때)
async fn post_chart(t: &Tg<'_>, ctx: &Value, cid: Option<&str>) {
    let kind = if ctx.get("exit").is_some() { "trade_close" } else { "trade_open" };
    if !wanted(t.st, kind) {
        return;
    }
    let cid = match cid {
        Some(c) if !c.is_empty() => c.to_string(),
        _ => {
            let st = t.st;
            let reason = crate::notify::room_chat(st, "reason").unwrap_or_default();
            if !reason.is_empty() {
                reason
            } else if let Some(Some(c)) = crate::notify::chat_for_kind_pub(st, Some(kind)) {
                c
            } else {
                let nc = crate::notify::Ctx { data: t.data, http: t.http, py: t.py };
                crate::notify::tg(&nc).map(|x| x.2).unwrap_or_default()
            }
        }
    };
    if cid.is_empty() {
        return;
    }
    let ctx = prep(t.st, ctx);
    let tfs = tfs_of(&ctx);
    if let Some(img) = image(t.st, t.data, t.http, &ctx, &tfs).await {
        let r = remember(t.data, &ctx);
        photo(t, &cid, &img, &caption(&ctx, &tfs), &buttons(&r, tfs.first().map(|s| s.as_str()).unwrap_or("5m"))).await;
    }
}

/// rooms.post("reason", …) - 글자 그대로 (버튼 때문에 안 되면 버튼 없이)
async fn room_post(t: &Tg<'_>, room: &str, text: &str, buttons: &[Value]) {
    let nc = crate::notify::Ctx { data: t.data, http: t.http, py: t.py };
    let Some((_, token, _)) = crate::notify::tg(&nc) else { return };
    if token.is_empty() || room.is_empty() {
        return;
    }
    let mut body = json!({"chat_id": room, "text": text.chars().take(4000).collect::<String>(), "disable_web_page_preview": true});
    if !buttons.is_empty() {
        body["reply_markup"] = json!({"inline_keyboard": buttons});
    }
    let out = crate::notify::call(&nc, &token, "sendMessage", &body).await;
    let ok = out.as_ref().map(|v| crate::pyfmt::truthy(v.get("ok"))).unwrap_or(false);
    if out.is_some() && !ok && !buttons.is_empty() {
        body.as_object_mut().unwrap().remove("reply_markup");
        crate::notify::call(&nc, &token, "sendMessage", &body).await;
    }
}

fn tag_rows(buttons: &Option<Value>) -> Vec<Value> {
    let mut out = vec![];
    for row in buttons.as_ref().and_then(|b| b.as_array()).cloned().unwrap_or_default() {
        let r: Vec<Value> = row.as_array().cloned().unwrap_or_default().into_iter()
            .filter(|b| b.get("callback_data").map(crate::settings::py_str).unwrap_or_default().starts_with("tg:")).collect();
        if !r.is_empty() {
            out.push(Value::Array(r));
        }
    }
    out
}

/// re.sub(r" · 계좌 \S+", "", x)
fn drop_acct(x: &str) -> String {
    let pat = " · 계좌 ";
    let mut out = String::new();
    let mut rest = x;
    while let Some(i) = rest.find(pat) {
        let after = &rest[i + pat.len()..];
        let n: usize = after.chars().take_while(|c| !c.is_whitespace()).map(|c| c.len_utf8()).sum();
        if n == 0 {
            out.push_str(&rest[..i + pat.len()]);
            rest = after;
            continue;
        }
        out.push_str(&rest[..i]);
        rest = &after[n..];
    }
    out.push_str(rest);
    out
}

fn compose(entry: bool, title: &str, body: &str, notes: &[String], tags: &[String]) -> String {
    let mut lines = vec![title.trim().to_string()];
    let b: Vec<&str> = body.split('\n').filter(|x| !x.trim().is_empty()).collect();
    if entry {
        lines.extend(b.iter().filter(|x| x.starts_with("가격") || x.starts_with("SL")).map(|x| drop_acct(x)));
        let ns: Vec<String> = notes.iter().filter(|n| !n.trim().is_empty()).map(|n| n.trim().to_string()).collect();
        if !notes.is_empty() {
            lines.push(String::new());
            lines.push("🔎 자동 판단".into());
            lines.extend(ns);
        }
    } else {
        let first = body.split("\n\n").next().unwrap_or("");
        lines.extend(first.split('\n').filter(|x| !x.trim().is_empty() && !x.starts_with("손익 ") && !x.starts_with("오늘 누적") && !x.starts_with("남은 포지션")).map(String::from));
        lines.push(format!("📝 진입 근거: {}", if tags.is_empty() { "없음 (아래 버튼으로 남기기)".to_string() } else { tags.join(", ") }));
    }
    lines.push(String::new());
    lines.push(if entry { "👇 근거 남기기" } else { "👇 근거 남기기 (청산 · 진입)" }.into());
    lines.join("\n")
}

/// telegram_report._entry_tags - 거래마다 진입 근거 이름 (추정 ❔)
fn entry_tags(data_dir: &Path, ids: &[i64]) -> Option<Vec<String>> {
    if ids.is_empty() {
        return Some(vec![]);
    }
    let c = rusqlite::Connection::open_with_flags(data_dir.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    c.busy_timeout(std::time::Duration::from_secs(5)).ok()?;
    let q = format!("SELECT trade_tag_map.trade_id, trade_tags.name, trade_tag_map.auto FROM trade_tag_map JOIN trade_tags ON trade_tags.id = trade_tag_map.tag_id \
                     WHERE trade_tag_map.trade_id IN ({}) AND trade_tags.type = 'entry'", vec!["?"; ids.len()].join(", "));
    let mut s = c.prepare(&q).ok()?;
    let rows: Vec<(i64, String, Option<i64>)> = s.query_map(rusqlite::params_from_iter(ids.iter()), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok()?.filter_map(|x| x.ok()).collect();
    let mut out: Vec<String> = vec![];
    for id in ids {
        for (tid, name, auto) in &rows {
            if tid == id {
                let n = format!("{name}{}", if auto.unwrap_or(0) != 0 { "❔" } else { "" });
                if !out.contains(&n) {
                    out.push(n);
                }
            }
        }
    }
    Some(out)
}

/// _chart_ctx
fn chart_ctx(data_dir: &Path, aid: i64, items: &[Item]) -> Option<Value> {
    let (_, lead, kst) = &items[0];
    let vol = fsum(items.iter().map(|x| x.1.volume));
    let avg = if vol != 0.0 { fsum(items.iter().map(|x| x.1.price * x.1.volume)) / vol } else { lead.price };
    let t_ev = *kst as f64 / 1e6;
    let mut ctx = json!({"aid": aid, "symbol": lead.symbol, "side": lead.position, "entry": [t_ev, avg]});
    if lead.entry == "CLOSE" {
        let mut ids: Vec<i64> = vec![];
        for x in items {
            if !ids.contains(&x.0) {
                ids.push(x.0);
            }
        }
        let c = rusqlite::Connection::open_with_flags(data_dir.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        c.busy_timeout(std::time::Duration::from_secs(5)).ok()?;
        // (진입가, 진입 시각 us, 랏, 방향, sl, tp)
        let mut trs: Vec<(Option<f64>, Option<i64>, Option<f64>, Option<String>, Option<f64>, Option<f64>)> = vec![];
        for id in &ids {
            if let Ok(r) = c.query_row("SELECT price_open, open_time, volume, position, sl, tp FROM trades WHERE id = ?", [id], |r| {
                Ok((r.get::<_, Option<f64>>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<f64>>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, Option<f64>>(4)?, r.get::<_, Option<f64>>(5)?))
            }) {
                trs.push((r.0, r.1.as_deref().and_then(crate::an::db_us), r.2, r.3, r.4, r.5));
            }
        }
        let ins: Vec<_> = trs.iter().filter(|t| t.0.map(|x| x != 0.0).unwrap_or(false) && t.1.is_some()).collect();
        if !ins.is_empty() {
            let any_v = ins.iter().any(|t| t.2.map(|x| x != 0.0).unwrap_or(false));
            let v = fsum(ins.iter().map(|t| t.2.unwrap_or(0.0)));
            let den = if any_v { if v != 0.0 { v } else { ins.len() as f64 } } else { ins.len() as f64 };
            let p_in = fsum(ins.iter().map(|t| t.0.unwrap() * t.2.filter(|x| *x != 0.0).unwrap_or(1.0))) / den;
            let t_in = ins.iter().map(|t| t.1.unwrap()).min().unwrap() as f64 / 1e6;
            ctx["entry"] = json!([t_in, p_in]);
            ctx["side"] = json!(ins[0].3.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| lead.position.clone()));
        }
        ctx["exit"] = json!([t_ev, avg]);
        ctx["sl"] = json!(trs.iter().find_map(|t| t.4.filter(|x| *x != 0.0)));
        ctx["tp"] = json!(trs.iter().find_map(|t| t.5.filter(|x| *x != 0.0)));
    }
    Some(ctx)
}

pub(crate) fn enabled(data_dir: &Path) -> bool {
    !data_dir.join("rust_reason.off").exists()
}

/// _post_reason_chart - 근거방이 있으면 근거 글 + 차트 한 장 · 없으면 차트만 체결 알림 방으로
pub(crate) async fn post(data_dir: std::path::PathBuf, http: reqwest::Client, py: String, aid: i64, items: Vec<Item>, title: String, body: String,
                         btns: Option<Value>, notes: Vec<String>) {
    let st = crate::settings::get(&data_dir).unwrap_or(Value::Null);
    let t = Tg { data: &data_dir, http: &http, py: &py, st: &st };
    let ctx = if cfg(&st).0 {
        let (d2, it2) = (data_dir.clone(), items.clone());
        tokio::task::spawn_blocking(move || chart_ctx(&d2, aid, &it2)).await.ok().flatten()
    } else { None };
    let Some(room) = crate::notify::room_chat(&st, "reason") else { return };
    if room.is_empty() {
        if let Some(c) = &ctx {
            post_chart(&t, c, None).await;
        }
        return;
    }
    let entry = items[0].1.entry == "OPEN";
    let mut tags = vec![];
    if !entry {
        let mut ids: Vec<i64> = vec![];
        for x in &items {
            if !ids.contains(&x.0) {
                ids.push(x.0);
            }
        }
        let d2 = data_dir.clone();
        tags = tokio::task::spawn_blocking(move || entry_tags(&d2, &ids)).await.ok().flatten().unwrap_or_default();
    }
    let text = compose(entry, &title, &body, &notes, &tags);
    let rows = tag_rows(&btns);
    if let Some(c) = &ctx {
        if wanted(&st, if entry { "trade_open" } else { "trade_close" }) {
            if send_with_text(&t, &room, &text, &rows, c).await {
                return;
            }
            room_post(&t, &room, &text, &rows).await;
            post_chart(&t, c, Some(&room)).await;
            return;
        }
    }
    room_post(&t, &room, &text, &rows).await;
}

/// 📈 체결 차트 시간봉 버튼 tc:<ref>:<tf> (services/trade_chart.py button) - 맨 위 칸을 그 시간봉으로 바꿈 · 답할 글
pub(crate) async fn button(data_dir: &Path, http: &reqwest::Client, py: &str, token: &str, base: &str, cid: &str, d: &str, mid: i64) -> String {
    let parts: Vec<&str> = d.split(':').collect();
    if parts.len() != 3 || tf_of(parts[2]).is_none() {
        return "알 수 없는 버튼".into();
    }
    let (r, tf) = (parts[1].to_string(), parts[2].to_string());
    let path = data_dir.join("trade_chart.json");
    let all: Map<String, Value> = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()).and_then(|v| v.as_object().cloned()).unwrap_or_default();
    let Some(ctx) = all.get(&r).filter(|v| crate::pyfmt::truthy(Some(v))).cloned() else { return "오래된 차트라 다시 그릴 수 없어요".into() };
    let old: Vec<String> = match ctx.get("tfs").and_then(|v| v.as_array()).filter(|a| !a.is_empty()) {
        Some(a) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        None => vec![ctx.get("tf").and_then(|v| v.as_str()).unwrap_or("5m").to_string()],
    };
    let mut tfs: Vec<String> = old.into_iter().filter(|t| tf_of(t).is_some()).collect();
    if tfs.is_empty() {
        tfs = vec!["5m".into()];
    }
    tfs[0] = tf.clone();
    let st = crate::settings::get(data_dir).unwrap_or(Value::Null);
    let Some(img) = image(&st, data_dir, http, &ctx, &tfs).await else { return "봉을 받지 못했어요".into() };
    let mut c = ctx.as_object().cloned().unwrap_or_default();
    c.insert("tfs".into(), json!(tfs));
    {
        let _g = FILE.lock().unwrap();
        let mut d2: Map<String, Value> = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()).and_then(|v| v.as_object().cloned()).unwrap_or_default();
        let mut cc = c.clone();
        cc.insert("saved".into(), json!(now_s()));
        d2.insert(r.clone(), Value::Object(cc));
        let tmp = data_dir.join("trade_chart.json.tmp");
        if !(std::fs::write(&tmp, crate::py_dumps(&Value::Object(d2))).is_ok() && std::fs::rename(&tmp, &path).is_ok()) {
            eprintln!("[rs 체결차트] 저장 실패");
        }
    }
    let cv = Value::Object(c.clone());
    let cap = c.get("caption").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from).unwrap_or_else(|| caption(&cv, &tfs));
    let mut kb: Vec<Value> = c.get("tag_rows").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    kb.extend(buttons(&r, &tf));
    let _ = py;
    let media = json!({"type": "photo", "media": "attach://p", "caption": cap.chars().take(1000).collect::<String>()});
    let Ok(part) = reqwest::multipart::Part::bytes(img).file_name("chart.png").mime_str("image/png") else { return "바꾸지 못했어요".into() };
    let form = reqwest::multipart::Form::new().text("chat_id", cid.to_string()).text("message_id", mid.to_string())
        .text("media", media.to_string()).text("reply_markup", json!({"inline_keyboard": kb}).to_string()).part("p", part);
    let ok = match http.post(format!("{base}/bot{token}/editMessageMedia")).multipart(form).timeout(std::time::Duration::from_secs(30)).send().await {
        Ok(r) => r.status().as_u16() == 200,
        Err(_) => false,
    };
    if ok { format!("위 칸 {tf}") } else { "바꾸지 못했어요".into() }
}
