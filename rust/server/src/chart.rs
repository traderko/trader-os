//! 🖼 차트 그림 (matplotlib 대신) - services/oneway.py chart_png 와 같은 내용 · 색 · 큰 글자
//!   그리기 tiny-skia · 글자 ab_glyph (맑은 고딕 - C:\Windows\Fonts\malgun.ttf · malgunbd.ttf, 없으면 None → Python 이 그림)
//!   글자 크기는 matplotlib 처럼 pt (110 dpi → px = pt × 110 / 72)

use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
use serde_json::Value;
use std::sync::OnceLock;
use tiny_skia::{Color, FillRule, LineCap, Paint, PathBuilder, Pixmap, Rect, Stroke, StrokeDash, Transform};

const DPI: f32 = 110.0;

thread_local! {
    static DPI_NOW: std::cell::Cell<f32> = const { std::cell::Cell::new(DPI) };     // 그림마다 dpi (일지 그림은 100)
}

fn pt(v: f32) -> f32 {
    v * DPI_NOW.with(|d| d.get()) / 72.0
}

fn load(paths: &[&str]) -> Option<FontArc> {
    for p in paths {
        if let Ok(b) = std::fs::read(p) {
            if let Ok(f) = FontArc::try_from_vec(b.clone()) {
                return Some(f);
            }
            if let Ok(f) = ab_glyph::FontVec::try_from_vec_and_index(b, 1).map(FontArc::new) {     // .ttc 의 한국어 (Noto)
                return Some(f);
            }
        }
    }
    None
}

pub fn font_ok() -> bool {
    fonts().is_some()
}

fn fonts() -> Option<&'static (FontArc, FontArc)> {
    static F: OnceLock<Option<(FontArc, FontArc)>> = OnceLock::new();
    F.get_or_init(|| {
        let env = std::env::var("TRADEROS_FONT").ok();
        let envb = std::env::var("TRADEROS_FONT_BOLD").ok();
        let mut reg = vec![r"C:\Windows\Fonts\malgun.ttf", r"C:\Windows\Fonts\NanumGothic.ttf", "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc"];
        let mut bold = vec![r"C:\Windows\Fonts\malgunbd.ttf", r"C:\Windows\Fonts\NanumGothicBold.ttf", "/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc"];
        if let Some(e) = env.as_deref() {
            reg.insert(0, e);
        }
        if let Some(e) = envb.as_deref() {
            bold.insert(0, e);
        }
        let r = load(&reg)?;
        let b = load(&bold).unwrap_or_else(|| r.clone());
        Some((r, b))
    }).as_ref()
}

/// matplotlib 글자 크기(pt = em) → ab_glyph 크기(글자 높이 기준)
fn em(font: &FontArc, size_pt: f32) -> PxScale {
    let upem = font.units_per_em().unwrap_or(1000.0);
    PxScale::from(pt(size_pt) * font.height_unscaled() / upem)
}

fn hex(s: &str, a: f32) -> Color {
    let h = s.trim_start_matches('#');
    let v = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap_or(0);
    Color::from_rgba8(v(0), v(2), v(4), (a.clamp(0.0, 1.0) * 255.0) as u8)
}

fn paint(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(c);
    p.anti_alias = true;
    p
}

pub enum H {
    L,
    R,
}
pub enum V {
    Top,
    Bottom,
    Center,
}

struct Canvas {
    pm: Pixmap,
    clip: Option<tiny_skia::Mask>,      // 축 안쪽만 (그림 모드)
}

impl Canvas {
    fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, color: Color, width_pt: f32, dash: Option<(f32, f32)>) {
        let mut pb = PathBuilder::new();
        pb.move_to(x0, y0);
        pb.line_to(x1, y1);
        let Some(path) = pb.finish() else { return };
        let w = pt(width_pt);
        let mut st = Stroke { width: w, line_cap: LineCap::Butt, ..Default::default() };
        if let Some((on, off)) = dash {
            st.dash = StrokeDash::new(vec![on * w, off * w], 0.0);
        }
        self.pm.stroke_path(&path, &paint(color), &st, Transform::identity(), self.clip.as_ref());
    }

    fn rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, color: Color) {
        if let Some(r) = Rect::from_ltrb(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1).max(y0.min(y1) + 1.0)) {
            match &self.clip {
                Some(m) => {
                    let path = PathBuilder::from_rect(r);
                    self.pm.fill_path(&path, &paint(color), FillRule::Winding, Transform::identity(), Some(m));
                }
                None => self.pm.fill_rect(r, &paint(color), Transform::identity(), None),
            }
        }
    }

    fn poly(&mut self, pts: &[(f32, f32)], color: Color) {
        let mut pb = PathBuilder::new();
        pb.move_to(pts[0].0, pts[0].1);
        for p in &pts[1..] {
            pb.line_to(p.0, p.1);
        }
        pb.close();
        if let Some(path) = pb.finish() {
            self.pm.fill_path(&path, &paint(color), FillRule::Winding, Transform::identity(), self.clip.as_ref());
        }
    }

    /// 글자 너비 (px)
    fn measure(font: &FontArc, size_pt: f32, s: &str) -> f32 {
        let sf = font.as_scaled(em(font, size_pt));
        let mut w = 0.0;
        let mut prev = None;
        for ch in s.chars() {
            let id = sf.glyph_id(ch);
            if let Some(p) = prev {
                w += sf.kern(p, id);
            }
            w += sf.h_advance(id);
            prev = Some(id);
        }
        w
    }

    /// 글자 (x, y = 기준점 · h/v 맞춤 - matplotlib ha/va 처럼)
    fn text(&mut self, font: &FontArc, size_pt: f32, x: f32, y: f32, s: &str, color: Color, h: H, v: V) {
        let scale = em(font, size_pt);
        let sf = font.as_scaled(scale);
        let w = Self::measure(font, size_pt, s);
        let asc = sf.ascent();
        let desc = sf.descent();
        let x0 = match h { H::L => x, H::R => x - w };
        let base = match v { V::Bottom => y + desc, V::Top => y + asc, V::Center => y + (asc + desc) / 2.0 };
        let (cw, ch_) = (self.pm.width() as i32, self.pm.height() as i32);
        let col = color.to_color_u8();
        let mut pen = x0;
        let mut prev = None;
        let data = self.pm.data_mut();
        for c in s.chars() {
            let id = sf.glyph_id(c);
            if let Some(p) = prev {
                pen += sf.kern(p, id);
            }
            let g = id.with_scale_and_position(scale, ab_glyph::point(pen, base));
            if let Some(o) = font.outline_glyph(g) {
                let bb = o.px_bounds();
                o.draw(|gx, gy, cov| {
                    let px = bb.min.x as i32 + gx as i32;
                    let py = bb.min.y as i32 + gy as i32;
                    if px < 0 || py < 0 || px >= cw || py >= ch_ {
                        return;
                    }
                    let i = ((py * cw + px) * 4) as usize;
                    let a = cov.clamp(0.0, 1.0) * col.alpha() as f32 / 255.0;
                    for (k, cv) in [col.red(), col.green(), col.blue()].iter().enumerate() {
                        data[i + k] = (data[i + k] as f32 * (1.0 - a) + *cv as f32 * a).round() as u8;
                    }
                    data[i + 3] = 255;
                });
            }
            pen += sf.h_advance(id);
            prev = Some(id);
        }
    }
}

/// matplotlib 처럼 보기 좋은 눈금 (5 ~ 9개)
fn nice_ticks(lo: f64, hi: f64) -> (Vec<f64>, usize) {
    let span = (hi - lo).max(1e-9);
    let raw = span / 7.0;
    let mag = 10f64.powf(raw.log10().floor());
    let step = [1.0, 2.0, 2.5, 5.0, 10.0].iter().map(|m| m * mag).find(|s| span / s <= 9.0).unwrap_or(10.0 * mag);
    let mut v = vec![];
    let mut t = (lo / step).ceil() * step;
    while t <= hi + step * 1e-9 {
        v.push(if t.abs() < step * 1e-9 { 0.0 } else { t });
        t += step;
    }
    let dec = if step >= 1.0 { 0 } else { (-step.log10()).ceil() as usize + if (step / mag - 2.5).abs() < 1e-9 { 1 } else { 0 } };
    (v, dec)
}

fn p2(v: f64) -> String {
    crate::live::fc(v, 2, false)
}

fn kst_hm(t: i64) -> String {
    let r = (t + 9 * 3600).rem_euclid(86400);
    format!("{:02}:{:02}", r / 3600, r % 3600 / 60)
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64()
}

fn tf_sec(tf: &str) -> i64 {
    match tf {
        "2m" => 120,
        "5m" => 300,
        "10m" => 600,
        "1h" => 3600,
        "2h" => 7200,
        _ => 60,
    }
}

fn tf_kr(tf: &str) -> &str {
    match tf {
        "2m" => "2분",
        "5m" => "5분",
        "10m" => "10분",
        "1h" => "1시간",
        "2h" => "2시간",
        o => o,
    }
}

/// 📏 원웨이 차트 (oneway.chart_png 와 같은 재료 · 실패하면 None)
pub fn oneway_png(c: &Value) -> Option<Vec<u8>> {
    let (reg, bold) = fonts()?;
    let tf = c["tf"].as_str()?;
    let sec = tf_sec(tf);
    let leg = &c["leg"];
    let (start, end, t0, t1) = (num(&leg["start"])?, num(&leg["end"])?, leg["t0"].as_f64()?, leg["t1"].as_f64()?);
    let ktr = num(&c["ktr"])?;
    let retrace = num(&c["retrace"])?;
    let up = c["d"].as_str()? == "up";
    struct B {
        t: i64,
        o: f64,
        h: f64,
        l: f64,
        c: f64,
    }
    let all: Vec<B> = c["cs"].as_array()?.iter().filter_map(|b| {
        let o = b["o"].as_f64()?;
        let cc = b["c"].as_f64()?;
        if o == 0.0 || cc == 0.0 {
            return None;
        }
        Some(B { t: b["t"].as_i64().or_else(|| b["t"].as_f64().map(|x| x as i64))?, o, h: b["h"].as_f64()?, l: b["l"].as_f64()?, c: cc })
    }).collect();
    let i0 = all.iter().position(|b| (b.t + sec) as f64 > t0).unwrap_or(all.len().saturating_sub(40));
    let from = i0.saturating_sub(15);
    let mut w: Vec<&B> = all[from..].iter().collect();
    if w.len() > 120 {
        w = w[w.len() - 120..].to_vec();
    }
    if w.len() < 5 || ktr <= 0.0 {
        return None;
    }
    let stop = if up { end - retrace * ktr } else { end + retrace * ktr };
    let mut y0 = w.iter().map(|b| b.l).fold(f64::INFINITY, f64::min).min(stop).min(start);
    let mut y1 = w.iter().map(|b| b.h).fold(f64::NEG_INFINITY, f64::max).max(stop).max(start);
    let pad = (y1 - y0) * 0.07;
    y0 -= pad;
    y1 += pad;
    let n = w.len();
    let (wpx, hpx) = (1100u32, 682u32);
    let mut cv = Canvas { pm: Pixmap::new(wpx, hpx)?, clip: None };
    cv.pm.fill(hex("#131722", 1.0));
    let (left, right, top, bottom) = (30.0f32, wpx as f32 - 75.0, 52.0f32, hpx as f32 - 47.0);
    let xs = |x: f64| -> f32 { left + ((x + 1.0) / (n as f64 + 3.0)) as f32 * (right - left) };
    let ys = |y: f64| -> f32 { bottom - ((y - y0) / (y1 - y0)) as f32 * (bottom - top) };
    let col = if up { "#26A69A" } else { "#F23645" };
    // 격자 · 눈금
    let (yt, dec) = nice_ticks(y0, y1);
    let gridc = hex("#2A2E39", 1.0);
    for t in &yt {
        let y = ys(*t);
        cv.line(left, y, right, y, gridc, 0.6, None);
        cv.text(reg, 14.0, right + 10.0, y, &format!("{:.*}", dec, t), hex("#B2B5BE", 1.0), H::L, V::Center);
    }
    let step = (n / 6).max(1);
    let mut j = 0;
    while j < n {
        let x = xs(j as f64);
        cv.line(x, top, x, bottom, gridc, 0.6, None);
        let lbl = kst_hm(w[j].t);
        let tw = Canvas::measure(reg, 13.0, &lbl);
        cv.text(reg, 13.0, x + tw / 2.0, bottom + 8.0, &lbl, hex("#B2B5BE", 1.0), H::R, V::Top);
        j += step;
    }
    // KTR 계단
    let kn = ((end - start).abs() / ktr) as i64 + 1;
    let kstep = (kn + 5) / 6;
    let kstep = kstep.max(1);
    for k in 1..=kn.min(30) {
        let y = if up { start + k as f64 * ktr } else { start - k as f64 * ktr };
        if !(y0 <= y && y <= y1) {
            break;
        }
        cv.line(left, ys(y), right, ys(y), hex("#787B86", 0.7), 0.8, Some((1.0, 1.65)));
        if k % kstep == 0 {
            cv.text(reg, 13.0, xs(-0.6), ys(y), &format!("{k} KTR"), hex("#B2B5BE", 1.0), H::L, V::Bottom);
        }
    }
    cv.line(left, ys(start), right, ys(start), hex(col, 1.0), 1.6, None);
    cv.line(left, ys(stop), right, ys(stop), hex("#FFB74D", 1.0), 1.8, Some((3.7, 1.6)));
    // 다리 화살표
    let j0 = w.iter().position(|b| (b.t + sec) as f64 > t0);
    let j1 = w.iter().position(|b| (b.t + sec) as f64 > t1);
    if let (Some(a), Some(b)) = (j0, j1) {
        if b >= a {
            let (ax, ay, bx, by) = (xs(a as f64), ys(start), xs(b as f64), ys(end));
            let (dx, dy) = (bx - ax, by - ay);
            let len = (dx * dx + dy * dy).sqrt().max(1.0);
            let (ux, uy) = (dx / len, dy / len);
            let hl = 26.0f32;
            let hw = 10.0f32;
            let c2 = hex(col, 0.45);
            cv.line(ax, ay, bx - ux * hl * 0.8, by - uy * hl * 0.8, c2, 2.0, None);
            cv.poly(&[(bx, by), (bx - ux * hl - uy * hw, by - uy * hl + ux * hw), (bx - ux * hl + uy * hw, by - uy * hl - ux * hw)], c2);
        }
    }
    // 캔들
    let bw = (xs(0.35) - xs(-0.35)).max(1.0);
    for (j, b) in w.iter().enumerate() {
        let c = hex(if b.c >= b.o { "#26A69A" } else { "#F23645" }, 1.0);
        let x = xs(j as f64);
        cv.line(x, ys(b.l), x, ys(b.h), c, 1.1, None);
        let lo = b.o.min(b.c);
        let hh = (b.c - b.o).abs().max(ktr * 0.01);
        cv.rect(x - bw / 2.0, ys(lo + hh), x + bw / 2.0, ys(lo), c);
    }
    let price = w[n - 1].c;
    cv.line(left, ys(price), right, ys(price), hex("#FFFFFF", 0.8), 0.9, Some((1.0, 1.65)));
    // 글자 (맨 위)
    cv.text(bold, 15.0, xs(-0.6), ys(start), &format!("시작 {}", p2(start)), hex(col, 1.0), H::L, if up { V::Top } else { V::Bottom });
    cv.text(bold, 15.0, xs(n as f64 * 0.4), ys(stop), &format!("여기 오면 멈춤 {}", p2(stop)), hex("#FFB74D", 1.0), H::L, if up { V::Top } else { V::Bottom });
    cv.text(bold, 15.0, xs(n as f64 + 1.6), ys(price), &format!("지금 {} ", p2(price)), hex("#FFFFFF", 1.0), H::R, if up { V::Bottom } else { V::Top });
    // 테두리
    for (a, b, c2, d) in [(left, top, right, top), (left, bottom, right, bottom), (left, top, left, bottom), (right, top, right, bottom)] {
        cv.line(a, b, c2, d, gridc, 0.8, None);
    }
    let label: String = c["label"].as_str()?.chars().filter(|ch| {
        let o = *ch as u32;
        !((0x2600..0x2800).contains(&o) || o >= 0x1F000 || o == 0xFE0F)
    }).collect();
    let kt = if up { (end - start) / ktr } else { (start - end) / ktr };
    let title = format!("{} {} {} · {}봉 · {:.1} KTR", label.trim(), if up { "상승" } else { "하락" }, c["grade"].as_str().unwrap_or(""), tf_kr(tf), kt);
    cv.text(bold, 20.0, left, top - 9.0, &title, hex("#E6E8EE", 1.0), H::L, V::Bottom);
    cv.pm.encode_png().ok()
}


fn kst_mdhm(t: i64) -> String {
    let s = t + 9 * 3600;
    let (_, m, d) = crate::lock::civil_from_days(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    format!("{m:02}/{d:02} {:02}:{:02}", r / 3600, r % 3600 / 60)
}

fn strip_emoji(s: &str) -> String {
    s.chars().filter(|ch| {
        let o = *ch as u32;
        !((0x2600..0x2800).contains(&o) || o >= 0x1F000 || o == 0xFE0F)
    }).collect::<String>().trim().to_string()
}

/// 쌍봉 가격 글자 (double_pattern._f)
fn f_dp(v: f64) -> String {
    if v.abs() >= 1000.0 { crate::live::fc(v, 1, false) } else { crate::live::fc(v, 2, false) }
}

/// 🔺 더블탑 · 더블바텀 차트 (services/double_pattern.chart_png 와 같은 재료) - 실패하면 None
pub fn double_png(label: &str, tf: &str, ev: &Value, cs: &Value) -> Option<Vec<u8>> {
    let (reg, bold) = fonts()?;
    struct B {
        t: i64,
        o: f64,
        h: f64,
        l: f64,
        c: f64,
    }
    let all: Vec<B> = cs.as_array()?.iter().map(|b| Some(B { t: b["t"].as_i64()?, o: b["o"].as_f64()?, h: b["h"].as_f64()?, l: b["l"].as_f64()?, c: b["c"].as_f64()? })).collect::<Option<_>>()?;
    let g = |k: &str| ev[k].as_f64();
    let (t1, t2, tn) = (ev["t1"].as_i64(), ev["t2"].as_i64(), ev["tn"].as_i64());
    let (p1, p2, neck, atr) = (g("p1")?, g("p2")?, g("neck")?, g("atr")?);
    let top = ev["kind"].as_str()? == "top";
    let stage_neck = ev["stage"].as_str()? == "neck";
    let target = if stage_neck { g("target")? } else { 0.0 };
    let i1 = t1.and_then(|t| all.iter().position(|b| b.t == t)).unwrap_or(all.len().saturating_sub(60));
    let w: Vec<&B> = all[i1.saturating_sub(15)..].iter().collect();
    if w.is_empty() {
        return None;
    }
    let idx = |t: Option<i64>| t.and_then(|t| w.iter().position(|b| b.t == t));
    let n = w.len() - 1;
    let lo = w.iter().map(|b| b.l).fold(f64::INFINITY, f64::min).min(if stage_neck { target } else { neck });
    let hi = w.iter().map(|b| b.h).fold(f64::NEG_INFINITY, f64::max).max(if stage_neck { target } else { neck });
    let pad = (hi - lo) * 0.08 + atr * 0.5;
    let (y0, y1) = (lo - pad, hi + pad);
    let (wpx, hpx) = (1100u32, 682u32);
    let mut cv = Canvas { pm: Pixmap::new(wpx, hpx)?, clip: None };
    cv.pm.fill(hex("#131722", 1.0));
    let (left, right, top_, bottom) = (30.0f32, wpx as f32 - 80.0, 50.0f32, hpx as f32 - 47.0);
    let xs = |x: f64| -> f32 { left + ((x + 1.0) / (n as f64 + 3.0)) as f32 * (right - left) };
    let ys = |y: f64| -> f32 { bottom - ((y - y0) / (y1 - y0)) as f32 * (bottom - top_) };
    let gridc = hex("#2A2E39", 1.0);
    let (yt, dec) = nice_ticks(y0, y1);
    for t in &yt {
        let y = ys(*t);
        cv.line(left, y, right, y, gridc, 0.6, None);
        cv.text(reg, 13.0, right + 10.0, y, &format!("{:.*}", dec, t), hex("#B2B5BE", 1.0), H::L, V::Center);
    }
    let step = (w.len() / 6).max(1);
    let mut j = 0;
    while j < w.len() {
        let x = xs(j as f64);
        cv.line(x, top_, x, bottom, gridc, 0.6, None);
        let lbl = kst_mdhm(w[j].t);
        let tw = Canvas::measure(reg, 12.0, &lbl);
        cv.text(reg, 12.0, x + tw / 2.0, bottom + 8.0, &lbl, hex("#B2B5BE", 1.0), H::R, V::Top);
        j += step;
    }
    let bw = (xs(0.35) - xs(-0.35)).max(1.0);
    for (k, b) in w.iter().enumerate() {
        let c = hex(if b.c >= b.o { "#26A69A" } else { "#F23645" }, 1.0);
        let x = xs(k as f64);
        cv.line(x, ys(b.l), x, ys(b.h), c, 1.2, None);
        let lo = b.o.min(b.c);
        let hh = (b.c - b.o).abs().max(atr * 0.02);
        cv.rect(x - bw / 2.0, ys(lo + hh), x + bw / 2.0, ys(lo), c);
    }
    let (k1, k2, kn) = (idx(t1), idx(t2), idx(tn));
    let off = atr * if top { 0.35 } else { -0.35 };
    let orange = hex("#FFB74D", 1.0);
    if let (Some(a), Some(b)) = (k1, k2) {
        cv.line(xs(a as f64), ys(p1), xs(b as f64), ys(p2), orange, 1.5, Some((1.0, 1.65)));
    }
    cv.line(left, ys(neck), right, ys(neck), hex("#42A5F5", 1.0), 2.0, None);
    if stage_neck {
        cv.line(left, ys(target), right, ys(target), hex("#AB47BC", 1.0), 1.6, Some((3.7, 1.6)));
    }
    let inv = if top { p1.max(p2) } else { p1.min(p2) };
    cv.line(left, ys(inv), right, ys(inv), hex("#9E9E9E", 1.0), 1.0, Some((3.7, 1.6)));
    cv.line(xs(n as f64), top_, xs(n as f64), bottom, hex("#FFFFFF", 0.25), 0.8, None);
    // 고점 표시 (▼ · ▲) + 글자
    let r = 10.0f32;
    for (k, p, nm) in [(k1, p1, "1차"), (k2, p2, "2차")] {
        let Some(k) = k else { continue };
        let (x, y) = (xs(k as f64), ys(p + off));
        if top {
            cv.poly(&[(x - r, y - r * 0.8), (x + r, y - r * 0.8), (x, y + r * 0.9)], orange);
        } else {
            cv.poly(&[(x - r, y + r * 0.8), (x + r, y + r * 0.8), (x, y - r * 0.9)], orange);
        }
        let s = format!("{nm} {}", f_dp(p));
        let tw = Canvas::measure(bold, 15.0, &s);
        cv.text(bold, 15.0, x + tw / 2.0, ys(p + off * 2.2), &s, orange, H::R, if top { V::Bottom } else { V::Top });
    }
    if let Some(k) = kn {
        let (x, y) = (xs(k as f64), ys(neck));
        let mut pb = PathBuilder::new();
        pb.push_circle(x, y, 6.0);
        if let Some(path) = pb.finish() {
            cv.pm.fill_path(&path, &paint(hex("#42A5F5", 1.0)), FillRule::Winding, Transform::identity(), None);
        }
    }
    let gap = atr * if top { -0.2 } else { 0.2 };
    cv.text(bold, 15.0, xs(0.5), ys(neck + gap), &format!(" 넥라인 {}", f_dp(neck)), hex("#42A5F5", 1.0), H::L, if top { V::Top } else { V::Bottom });
    if stage_neck {
        cv.text(reg, 14.0, xs(0.5), ys(target + gap), &format!(" 높이만큼 목표 {}", f_dp(target)), hex("#CE93D8", 1.0), H::L, if top { V::Top } else { V::Bottom });
    }
    cv.text(reg, 12.0, xs(n as f64 + 0.4), ys(inv), &format!("무효 {} ", f_dp(inv)), hex("#BDBDBD", 1.0), H::R, if top { V::Bottom } else { V::Top });
    for (a, b, c2, d) in [(left, top_, right, top_), (left, bottom, right, bottom), (left, top_, left, bottom), (right, top_, right, bottom)] {
        cv.line(a, b, c2, d, gridc, 0.8, None);
    }
    let name = if top { "더블탑" } else { "더블바텀" };
    let st = if !stage_neck { "꺾임 (확정 전)".to_string() } else { format!("넥라인 {} 마감 · 확정", if top { "아래" } else { "위" }) };
    let tfk = match tf { "5m" => "5분", "10m" => "10분", "1h" => "1시간", "2h" => "2시간", o => o };
    cv.text(bold, 18.0, left, top_ - 9.0, &format!("{} {tfk}봉 {name} · {st}", strip_emoji(label)), hex("#E6E8EE", 1.0), H::L, V::Bottom);
    cv.pm.encode_png().ok()
}


/// 💹 복리 계좌 성장 (services/compound.png) - {xs, bal, paid, per}
pub fn compound_png(v: &Value) -> Option<Vec<u8>> {
    let (reg, _) = fonts()?;
    let xsv: Vec<f64> = v["xs"].as_array()?.iter().map(|x| x.as_f64()).collect::<Option<_>>()?;
    let bal: Vec<f64> = v["bal"].as_array()?.iter().map(|x| x.as_f64()).collect::<Option<_>>()?;
    let paid: Vec<f64> = v["paid"].as_array()?.iter().map(|x| x.as_f64()).collect::<Option<_>>()?;
    if xsv.len() < 2 || bal.len() != xsv.len() || paid.len() != xsv.len() {
        return None;
    }
    let per = v["per"].as_str().unwrap_or("일");
    let (x0, x1) = (xsv[0], *xsv.last()?);
    let lo = bal.iter().chain(paid.iter()).cloned().fold(f64::INFINITY, f64::min);
    let hi = bal.iter().chain(paid.iter()).cloned().fold(f64::NEG_INFINITY, f64::max);
    let padx = (x1 - x0) * 0.05;
    let pady = (hi - lo).max(1.0) * 0.05;
    let (ax0, ax1, ay0, ay1) = (x0 - padx, x1 + padx, lo - pady, hi + pady);
    let (wpx, hpx) = (990u32, 550u32);
    let mut cv = Canvas { pm: Pixmap::new(wpx, hpx)?, clip: None };
    cv.pm.fill(hex("#141414", 1.0));
    let (yt, _) = nice_ticks(ay0, ay1);
    let lab = |t: f64| format!("${}", crate::live::fc(t, 0, false));
    let lw = yt.iter().map(|t| Canvas::measure(reg, 12.0, &lab(*t))).fold(0.0f32, f32::max);
    let (left, right, top, bottom) = (lw + 24.0, wpx as f32 - 20.0, 46.0f32, hpx as f32 - 70.0);
    let xs = |x: f64| -> f32 { left + ((x - ax0) / (ax1 - ax0)) as f32 * (right - left) };
    let ys = |y: f64| -> f32 { bottom - ((y - ay0) / (ay1 - ay0)) as f32 * (bottom - top) };
    let gridc = hex("#2A2A2A", 1.0);
    for t in &yt {
        let y = ys(*t);
        cv.line(left, y, right, y, gridc, 0.8, None);
        cv.text(reg, 12.0, left - 8.0, y, &lab(*t), hex("#DDDDDD", 1.0), H::R, V::Center);
    }
    let (xt, xd) = nice_ticks(ax0, ax1);
    for t in &xt {
        let x = xs(*t);
        cv.line(x, top, x, bottom, gridc, 0.8, None);
        let l = format!("{:.*}", xd, t);
        let tw = Canvas::measure(reg, 12.0, &l);
        cv.text(reg, 12.0, x + tw / 2.0, bottom + 6.0, &l, hex("#DDDDDD", 1.0), H::R, V::Top);
    }
    let mut series = |ys_: &[f64], col: &str, w: f32| {
        let mut pb = PathBuilder::new();
        pb.move_to(xs(xsv[0]), ys(ys_[0]));
        for (x, y) in xsv.iter().zip(ys_.iter()).skip(1) {
            pb.line_to(xs(*x), ys(*y));
        }
        if let Some(path) = pb.finish() {
            let st = Stroke { width: pt(w), line_cap: LineCap::Round, line_join: tiny_skia::LineJoin::Round, ..Default::default() };
            cv.pm.stroke_path(&path, &paint(hex(col, 1.0)), &st, Transform::identity(), None);
        }
    };
    series(&paid, "#9E9E9E", 2.0);
    series(&bal, "#00E676", 2.5);
    for (a, b, c2, d) in [(left, top, right, top), (left, bottom, right, bottom), (left, top, left, bottom), (right, top, right, bottom)] {
        cv.line(a, b, c2, d, hex("#444444", 1.0), 0.8, None);
    }
    // 범례 (왼쪽 위)
    let (lx, ly) = (left + 12.0, top + 12.0);
    let bw = Canvas::measure(reg, 12.0, "계좌 자산").max(Canvas::measure(reg, 12.0, "납입원금")) + 70.0;
    cv.rect(lx, ly, lx + bw, ly + 64.0, hex("#1E1E1E", 0.9));
    for (a, b, c2, d) in [(lx, ly, lx + bw, ly), (lx, ly + 64.0, lx + bw, ly + 64.0), (lx, ly, lx, ly + 64.0), (lx + bw, ly, lx + bw, ly + 64.0)] {
        cv.line(a, b, c2, d, hex("#444444", 1.0), 0.8, None);
    }
    for (i, (nm, col, w)) in [("납입원금", "#9E9E9E", 2.0f32), ("계좌 자산", "#00E676", 2.5)].iter().enumerate() {
        let y = ly + 18.0 + i as f32 * 28.0;
        cv.line(lx + 10.0, y, lx + 46.0, y, hex(col, 1.0), *w, None);
        cv.text(reg, 12.0, lx + 56.0, y, nm, hex("#EEEEEE", 1.0), H::L, V::Center);
    }
    let tw = Canvas::measure(reg, 16.0, "계좌 성장");
    cv.text(reg, 16.0, (left + right) / 2.0 + tw / 2.0, top - 10.0, "계좌 성장", hex("#EEEEEE", 1.0), H::R, V::Bottom);
    let pw = Canvas::measure(reg, 12.0, per);
    cv.text(reg, 12.0, (left + right) / 2.0 + pw / 2.0, hpx as f32 - 12.0, per, hex("#DDDDDD", 1.0), H::R, V::Bottom);
    cv.pm.encode_png().ok()
}


/// 🖼 모양 목록으로 그리기 (Python 이 matplotlib 대신 그릴 것을 적어 보냄) - 캔들 + 띠 · 선 · 글자
///   한 칸: {w, h, bg, xlim, ylim, bars:[{t,o,h,l,c}], bar_min, wick, bars_at, items:[…], xticks:{step, fmt, size}, ytick_size, title:{text,size}}
///   여러 칸(위아래): {w, panel_h, bg, panels:[한 칸, …]}
///   items: band · hline · vline · seg · text · poly · fill · marker · box · atext - 적힌 순서대로 (bars_at 번째에 캔들)
pub fn spec_png(v: &Value) -> Option<Vec<u8>> {
    if v["fig"].as_bool().unwrap_or(false) {
        return fig_png(v);
    }
    let panels: Vec<Value> = match v["panels"].as_array() {
        Some(a) if !a.is_empty() => a.clone(),
        _ => vec![v.clone()],
    };
    let wpx = v["w"].as_u64().unwrap_or(1100) as u32;
    let ph = v["panel_h"].as_u64().or_else(|| v["h"].as_u64()).unwrap_or(682) as u32;
    let mut cv = Canvas { pm: Pixmap::new(wpx, ph * panels.len() as u32)?, clip: None };
    cv.pm.fill(hex(v["bg"].as_str().unwrap_or("#131722"), 1.0));
    for (pi, p) in panels.iter().enumerate() {
        draw_panel(&mut cv, p, wpx as f32, (pi as u32 * ph) as f32, ph as f32)?;
    }
    cv.pm.encode_png().ok()
}

fn fmt_tick(t: i64, fmt: &str) -> String {
    match fmt {
        "%m/%d %H:%M" => kst_mdhm(t),
        "%m/%d %H시" => {
            let s = kst_mdhm(t);
            format!("{}시", &s[..s.len() - 3])
        }
        _ => kst_hm(t),
    }
}

fn draw_panel(cv: &mut Canvas, v: &Value, wpx: f32, oy: f32, hpx: f32) -> Option<()> {
    let (reg, bold) = fonts()?;
    let f = |k: &str| v[k].as_f64();
    let (xl0, xl1) = (v["xlim"][0].as_f64()?, v["xlim"][1].as_f64()?);
    let (y0, y1) = (v["ylim"][0].as_f64()?, v["ylim"][1].as_f64()?);
    if !(y1 > y0) || !(xl1 > xl0) {
        return None;
    }
    let bars = v["bars"].as_array().cloned().unwrap_or_default();
    if let Some(bg) = v["bg"].as_str() {
        cv.rect(0.0, oy, wpx, oy + hpx, hex(bg, 1.0));
    }
    let ysz = f("ytick_size").unwrap_or(14.0) as f32;
    let (yt, dec) = nice_ticks(y0, y1);
    let (left, right, top, bottom) = (30.0f32, wpx - 75.0, oy + 52.0, oy + hpx - 47.0);
    let xs = |x: f64| -> f32 { left + ((x - xl0) / (xl1 - xl0)) as f32 * (right - left) };
    let ys = |y: f64| -> f32 { bottom - ((y - y0) / (y1 - y0)) as f32 * (bottom - top) };
    let clip_y = |y: f32| y.clamp(top, bottom);
    let gridc = hex("#2A2E39", 1.0);
    for t in &yt {
        let y = ys(*t);
        cv.line(left, y, right, y, gridc, 0.6, None);
        cv.text(reg, ysz, right + 10.0, y, &format!("{:.*}", dec, t), hex("#B2B5BE", 1.0), H::L, V::Center);
    }
    let xt = &v["xticks"];
    let step = xt["step"].as_u64().unwrap_or(((bars.len() / 6).max(1)) as u64).max(1) as usize;
    let xsz = xt["size"].as_f64().unwrap_or(13.0) as f32;
    let fmt = xt["fmt"].as_str().unwrap_or("%H:%M").to_string();
    let mut j = 0;
    while j < bars.len() {
        let x = xs(j as f64);
        cv.line(x, top, x, bottom, gridc, 0.6, None);
        if let Some(t) = bars[j]["t"].as_i64() {
            let lbl = fmt_tick(t, &fmt);
            let tw = Canvas::measure(reg, xsz, &lbl);
            let xa = (x - tw / 2.0).max(2.0).min(wpx - tw - 2.0);
            cv.text(reg, xsz, xa + tw, bottom + 8.0, &lbl, hex("#B2B5BE", 1.0), H::R, V::Top);
        }
        j += step;
    }
    let bar_min = f("bar_min").unwrap_or(0.0);
    let wick = f("wick").unwrap_or(1.1) as f32;
    let bars_at = v["bars_at"].as_u64().unwrap_or(u64::MAX) as usize;
    let items = v["items"].as_array().cloned().unwrap_or_default();
    let up_c = v["up"].as_str().unwrap_or("#26A69A").to_string();
    let dn_c = v["dn"].as_str().unwrap_or("#F23645").to_string();
    let draw_bars = |cv: &mut Canvas| {
        let bw = (xs(0.35) - xs(-0.35)).max(1.0);
        for (k, b) in bars.iter().enumerate() {
            let (Some(o), Some(h), Some(l), Some(c)) = (b["o"].as_f64(), b["h"].as_f64(), b["l"].as_f64(), b["c"].as_f64()) else { continue };
            let col = hex(if c >= o { up_c.as_str() } else { dn_c.as_str() }, 1.0);
            let x = xs(k as f64);
            cv.line(x, clip_y(ys(l)), x, clip_y(ys(h)), col, wick, None);
            let lo = o.min(c);
            let hh = (c - o).abs().max(bar_min);
            cv.rect(x - bw / 2.0, clip_y(ys(lo + hh)), x + bw / 2.0, clip_y(ys(lo)), col);
        }
    };
    for (i, it) in items.iter().enumerate() {
        if i == bars_at {
            draw_bars(cv);
        }
        let col = hex(it["color"].as_str().unwrap_or("#FFFFFF"), it["alpha"].as_f64().unwrap_or(1.0) as f32);
        let dash = match it["dash"].as_str() { Some(":") => Some((1.0, 1.65)), Some("--") => Some((3.7, 1.6)), _ => None };
        let lw = it["width"].as_f64().unwrap_or(1.0) as f32;
        match it["type"].as_str()? {
            "band" => {
                let (lo, hi) = (it["lo"].as_f64()?, it["hi"].as_f64()?);
                let xa = it["x0"].as_f64().map(xs).unwrap_or(left);
                let xb = it["x1"].as_f64().map(xs).unwrap_or(right);
                cv.rect(xa.max(left), clip_y(ys(hi)), xb.min(right), clip_y(ys(lo)), col);
            }
            "box" => {
                let (x0, lo, w, hi) = (it["x0"].as_f64()?, it["lo"].as_f64()?, it["w"].as_f64()?, it["hi"].as_f64()?);
                let (xa, xb) = (xs(x0).max(left), xs(x0 + w).min(right));
                let (ya, yb) = (clip_y(ys(hi)), clip_y(ys(lo)));
                cv.rect(xa, ya, xb, yb, col);
                let ec = hex(it["edge"].as_str().unwrap_or("#9E9E9E"), it["edge_alpha"].as_f64().unwrap_or(1.0) as f32);
                let ew = it["edge_width"].as_f64().unwrap_or(1.0) as f32;
                let ed = if it["edge_dash"].as_str() == Some("--") { Some((3.7, 1.6)) } else { None };
                for (a, b, c2, d) in [(xa, ya, xb, ya), (xa, yb, xb, yb), (xa, ya, xa, yb), (xb, ya, xb, yb)] {
                    cv.line(a, b, c2, d, ec, ew, ed);
                }
            }
            "hline" => {
                let y = it["y"].as_f64()?;
                if y0 <= y && y <= y1 {
                    cv.line(left, ys(y), right, ys(y), col, lw, dash);
                }
            }
            "vline" => {
                let x = it["x"].as_f64()?;
                cv.line(xs(x), top, xs(x), bottom, col, lw, dash);
            }
            "seg" => {
                cv.line(xs(it["x0"].as_f64()?), clip_y(ys(it["y0"].as_f64()?)), xs(it["x1"].as_f64()?), clip_y(ys(it["y1"].as_f64()?)), col, lw, dash);
            }
            "poly" => {
                let pts: Vec<(f32, f32)> = it["pts"].as_array()?.iter().filter_map(|p| Some((xs(p[0].as_f64()?), clip_y(ys(p[1].as_f64()?))))).collect();
                if pts.len() >= 2 {
                    let mut pb = PathBuilder::new();
                    pb.move_to(pts[0].0, pts[0].1);
                    for p in &pts[1..] {
                        pb.line_to(p.0, p.1);
                    }
                    if let Some(path) = pb.finish() {
                        let w = pt(lw);
                        let mut st = Stroke { width: w, line_cap: LineCap::Round, line_join: tiny_skia::LineJoin::Round, ..Default::default() };
                        if let Some((on, off)) = dash {
                            st.dash = StrokeDash::new(vec![on * w, off * w], 0.0);
                        }
                        cv.pm.stroke_path(&path, &paint(col), &st, Transform::identity(), None);
                    }
                }
            }
            "fill" => {
                let xsv = it["xs"].as_array()?;
                let (lov, hiv) = (it["lo"].as_array()?, it["hi"].as_array()?);
                if xsv.len() >= 2 && lov.len() == xsv.len() && hiv.len() == xsv.len() {
                    let mut pb = PathBuilder::new();
                    pb.move_to(xs(xsv[0].as_f64()?), clip_y(ys(hiv[0].as_f64()?)));
                    for k in 1..xsv.len() {
                        pb.line_to(xs(xsv[k].as_f64()?), clip_y(ys(hiv[k].as_f64()?)));
                    }
                    for k in (0..xsv.len()).rev() {
                        pb.line_to(xs(xsv[k].as_f64()?), clip_y(ys(lov[k].as_f64()?)));
                    }
                    pb.close();
                    if let Some(path) = pb.finish() {
                        cv.pm.fill_path(&path, &paint(col), FillRule::Winding, Transform::identity(), None);
                    }
                }
            }
            "marker" => {
                let (x, y) = (xs(it["x"].as_f64()?), ys(it["y"].as_f64()?));
                let r = it["r"].as_f64().unwrap_or(10.0) as f32;
                let pts: Vec<(f32, f32)> = match it["shape"].as_str().unwrap_or("o") {
                    "^" => vec![(x, y - r), (x + r * 0.9, y + r * 0.7), (x - r * 0.9, y + r * 0.7)],
                    "v" => vec![(x, y + r), (x + r * 0.9, y - r * 0.7), (x - r * 0.9, y - r * 0.7)],
                    "X" => {
                        let (a, b) = (r, r * 0.35);
                        vec![(x - a, y - a + b), (x - a + b, y - a), (x, y - b), (x + a - b, y - a), (x + a, y - a + b), (x + b, y), (x + a, y + a - b), (x + a - b, y + a), (x, y + b), (x - a + b, y + a), (x - a, y + a - b), (x - b, y)]
                    }
                    _ => {
                        let mut pb = PathBuilder::new();
                        pb.push_circle(x, y, r);
                        if let Some(path) = pb.finish() {
                            cv.pm.fill_path(&path, &paint(col), FillRule::Winding, Transform::identity(), None);
                        }
                        continue;
                    }
                };
                cv.poly(&pts, col);
                if let Some(ec) = it["edge"].as_str() {
                    let ew = it["edge_width"].as_f64().unwrap_or(1.0) as f32;
                    for k in 0..pts.len() {
                        let (a, b) = (pts[k], pts[(k + 1) % pts.len()]);
                        cv.line(a.0, a.1, b.0, b.1, hex(ec, 1.0), ew, None);
                    }
                }
            }
            "text" | "atext" => {
                let font = if it["bold"].as_bool().unwrap_or(false) { bold } else { reg };
                let size = it["size"].as_f64().unwrap_or(14.0) as f32;
                let s = it["s"].as_str().unwrap_or("");
                let (x, y) = if it["type"].as_str() == Some("atext") {
                    (left + it["x"].as_f64()? as f32 * (right - left), bottom - it["y"].as_f64()? as f32 * (bottom - top))
                } else {
                    (xs(it["x"].as_f64()?), ys(it["y"].as_f64()?))
                };
                let lines: Vec<&str> = s.split('\n').collect();
                let lh = pt(size) * 1.2;
                let total = lh * lines.len() as f32;
                let first = match it["va"].as_str() { Some("top") => y, Some("center") => y - total / 2.0, _ => y - total };
                let ha = it["ha"].as_str().unwrap_or("left");
                if let Some(bg) = it["bg"].as_str() {
                    let wmax = lines.iter().map(|l| Canvas::measure(font, size, l)).fold(0.0f32, f32::max);
                    let xa = match ha { "right" => x - wmax, "center" => x - wmax / 2.0, _ => x };
                    cv.rect(xa - 2.0, first - 2.0, xa + wmax + 2.0, first + total + 2.0, hex(bg, it["bg_alpha"].as_f64().unwrap_or(0.8) as f32));
                }
                for (k, l) in lines.iter().enumerate() {
                    let yy = first + lh * k as f32;
                    let tw = Canvas::measure(font, size, l);
                    let xa = match ha { "right" => x - tw, "center" => x - tw / 2.0, _ => x };
                    if it["clip"].as_bool().unwrap_or(false) && (yy < top - 2.0 || yy + lh > bottom + 2.0 || xa > right) {
                        continue;
                    }
                    cv.text(font, size, xa, yy, l, col, H::L, V::Top);
                }
            }
            _ => {}
        }
    }
    if bars_at >= items.len() {
        draw_bars(cv);
    }
    for (a, b, c2, d) in [(left, top, right, top), (left, bottom, right, bottom), (left, top, left, bottom), (right, top, right, bottom)] {
        cv.line(a, b, c2, d, gridc, 0.8, None);
    }
    if let Some(t) = v["title"]["text"].as_str() {
        cv.text(bold, v["title"]["size"].as_f64().unwrap_or(20.0) as f32, left, top - 9.0, &strip_emoji(t), hex("#E6E8EE", 1.0), H::L, V::Bottom);
    }
    Some(())
}


// ── 그림 모드: matplotlib 그림(figure) 을 그대로 옮긴 것 (services/rsplot.py 가 matplotlib 호출을 적어 보냄) ──
//   {fig:true, w, h, dpi, bg, axes:[{rect:[x,y,w,h] px, face, off, xlim, ylim, items, yticks:{at,labels,side,size,color},
//    xticks:{at,labels,size,color}, grid:{color,width,axis}, frame, title:{text,size,color,bold,pad}}], texts:[…], tables:[…]}

fn dash_of(it: &Value, key: &str, lw: f32) -> Option<(f32, f32)> {
    let d = &it[key];
    if let Some(a) = d.as_array() {
        let _ = lw;
        return Some((a.first()?.as_f64()? as f32, a.get(1)?.as_f64()? as f32));     // matplotlib 처럼 선 굵기 배수
    }
    match d.as_str() {
        Some(":") => Some((1.0, 1.65)),
        Some("--") => Some((3.7, 1.6)),
        Some("-.") => Some((6.4, 1.6)),
        _ => None,
    }
}

/// matplotlib 처럼 글자 높이 = 'l' 윗끝 · 'p' 아랫끝 (px, 둘 다 양수)
fn lp(font: &FontArc, size: f32) -> (f32, f32) {
    let scale = em(font, size);
    let sf = font.as_scaled(scale);
    let b = |c: char| font.outline_glyph(sf.glyph_id(c).with_scale_and_position(scale, ab_glyph::point(0.0, 0.0))).map(|o| o.px_bounds());
    let a = b('l').map(|r| -r.min.y).unwrap_or(pt(size) * 0.76);
    let d = b('p').map(|r| r.max.y).unwrap_or(pt(size) * 0.22);
    (a, d)
}

/// matplotlib va 맞춤으로 한 줄 (x = 왼쪽)
fn put(cv: &mut Canvas, font: &FontArc, size: f32, x: f32, y: f32, s: &str, col: Color, va: &str) {
    let (a, d) = lp(font, size);
    let base = match va { "top" => y + a, "center" | "center_baseline" => y + (a - d) / 2.0, "bottom" => y - d, _ => y };
    let desc = font.as_scaled(em(font, size)).descent();
    cv.text(font, size, x, base - desc, s, col, H::L, V::Bottom);
}

fn wrap_lines(font: &FontArc, size: f32, s: &str, wmax: f32) -> Vec<String> {
    let mut out = vec![];
    for para in s.split('\n') {
        if wmax <= 0.0 || Canvas::measure(font, size, para) <= wmax {
            out.push(para.to_string());
            continue;
        }
        let mut cur = String::new();
        for word in para.split(' ') {
            let cand = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
            if !cur.is_empty() && Canvas::measure(font, size, &cand) > wmax {
                out.push(std::mem::take(&mut cur));
                cur = word.to_string();
            } else {
                cur = cand;
            }
        }
        out.push(cur);
    }
    out
}

/// 글자 한 덩어리 (여러 줄 · 배경 · 줄 간격) - x, y = 기준점 px
#[allow(clippy::too_many_arguments)]
fn text_block(cv: &mut Canvas, it: &Value, x: f32, y: f32, clip: Option<(f32, f32, f32, f32)>) {
    let Some((reg, bold)) = fonts() else { return };
    let font = if it["bold"].as_bool().unwrap_or(false) { bold } else { reg };
    let size = it["size"].as_f64().unwrap_or(12.0) as f32;
    let s = it["s"].as_str().unwrap_or("");
    let lines = wrap_lines(font, size, &strip_emoji(s), it["wrap"].as_f64().unwrap_or(0.0) as f32);
    let ls = it["linespacing"].as_f64().unwrap_or(1.2) as f32;
    let (a, d) = lp(font, size);
    let lh = pt(size) * ls;                                  // 줄 간격 = 글자 크기 × linespacing (matplotlib)
    let total = lh * (lines.len().max(1) as f32 - 1.0) + a + d;
    let va = it["va"].as_str().unwrap_or("baseline");
    let first = match va { "top" => y, "center" | "center_baseline" => y - total / 2.0, "baseline" => y - a, _ => y - total };   // 덩어리 윗끝
    let ha = it["ha"].as_str().unwrap_or("left");
    let col = hex(it["color"].as_str().unwrap_or("#FFFFFF"), it["alpha"].as_f64().unwrap_or(1.0) as f32);
    let wmax = lines.iter().map(|l| Canvas::measure(font, size, l)).fold(0.0f32, f32::max);
    let xa0 = match ha { "right" => x - wmax, "center" => x - wmax / 2.0, _ => x };
    if let Some((l, t, r, b)) = clip {
        if xa0 > r || xa0 + wmax < l || first > b || first + total < t {
            return;
        }
    }
    if let Some(bg) = it["bg"].as_str() {
        let pad = pt(it["pad"].as_f64().unwrap_or(1.5) as f32 * if it["pad_em"].as_bool().unwrap_or(false) { size } else { 1.0 });
        let keep = cv.clip.take();
        cv.rect(xa0 - pad, first - pad, xa0 + wmax + pad, first + total + pad, hex(bg, it["bg_alpha"].as_f64().unwrap_or(1.0) as f32));
        cv.clip = keep;
    }
    for (k, l) in lines.iter().enumerate() {
        let yy = first + lh * k as f32;
        let tw = Canvas::measure(font, size, l);
        let xa = match ha { "right" => x - tw, "center" => x - tw / 2.0, _ => x };
        put(cv, font, size, xa, yy, l, col, "top");
    }
}

fn fig_png(v: &Value) -> Option<Vec<u8>> {
    let dpi = v["dpi"].as_f64().unwrap_or(100.0) as f32;
    let old = DPI_NOW.with(|d| d.replace(dpi));
    let out = (|| {
        let (reg, _) = fonts()?;
        let (w, h) = (v["w"].as_u64()? as u32, v["h"].as_u64()? as u32);
        let mut cv = Canvas { pm: Pixmap::new(w, h)?, clip: None };
        cv.pm.fill(hex(v["bg"].as_str().unwrap_or("#131722"), 1.0));
        for ax in v["axes"].as_array().cloned().unwrap_or_default() {
            draw_ax(&mut cv, &ax, reg)?;
        }
        for t in v["tables"].as_array().cloned().unwrap_or_default() {
            draw_table(&mut cv, &t);
        }
        for t in v["texts"].as_array().cloned().unwrap_or_default() {
            let (x, y) = (t["x"].as_f64()? as f32, t["y"].as_f64()? as f32);
            text_block(&mut cv, &t, x, y, None);
        }
        cv.pm.encode_png().ok()
    })();
    DPI_NOW.with(|d| d.set(old));
    out
}

fn draw_table(cv: &mut Canvas, t: &Value) {
    let Some((reg, _)) = fonts() else { return };
    let (x0, y0) = (t["x"].as_f64().unwrap_or(0.0) as f32, t["y"].as_f64().unwrap_or(0.0) as f32);
    let rh = t["row_h"].as_f64().unwrap_or(24.0) as f32;
    let size = t["size"].as_f64().unwrap_or(12.0) as f32;
    let cw: Vec<f32> = t["col_w"].as_array().map(|a| a.iter().filter_map(|x| x.as_f64()).map(|x| x as f32).collect()).unwrap_or_default();
    let edge = hex(t["edge"].as_str().unwrap_or("#2A2E39"), 1.0);
    for (i, row) in t["rows"].as_array().cloned().unwrap_or_default().iter().enumerate() {
        let y = y0 + rh * i as f32;
        let mut x = x0;
        for (j, c) in row.as_array().cloned().unwrap_or_default().iter().enumerate() {
            let w = *cw.get(j).unwrap_or(&60.0);
            if let Some(bg) = c["bg"].as_str() {
                cv.rect(x, y, x + w, y + rh, hex(bg, 1.0));
            }
            for (a, b, c2, d) in [(x, y, x + w, y), (x, y + rh, x + w, y + rh), (x, y, x, y + rh), (x + w, y, x + w, y + rh)] {
                cv.line(a, b, c2, d, edge, 0.75, None);
            }
            let s = c["s"].as_str().unwrap_or("");
            let tw = Canvas::measure(reg, size, s);
            cv.text(reg, size, x + (w - tw) / 2.0, y + rh / 2.0, s, hex(c["color"].as_str().unwrap_or("#D1D4DC"), 1.0), H::L, V::Center);
            x += w;
        }
    }
}

fn draw_ax(cv: &mut Canvas, v: &Value, reg: &FontArc) -> Option<()> {
    let r = v["rect"].as_array()?;
    let (left, top) = (r[0].as_f64()? as f32, r[1].as_f64()? as f32);
    let (right, bottom) = (left + r[2].as_f64()? as f32, top + r[3].as_f64()? as f32);
    let off = v["off"].as_bool().unwrap_or(false);
    let (xl0, xl1) = (v["xlim"][0].as_f64().unwrap_or(0.0), v["xlim"][1].as_f64().unwrap_or(1.0));
    let (y0, y1) = (v["ylim"][0].as_f64().unwrap_or(0.0), v["ylim"][1].as_f64().unwrap_or(1.0));
    let xs = |x: f64| -> f32 { left + ((x - xl0) / (xl1 - xl0)) as f32 * (right - left) };
    let ys = |y: f64| -> f32 { bottom - ((y - y0) / (y1 - y0)) as f32 * (bottom - top) };
    if !off {
        if let Some(f) = v["face"].as_str() {
            cv.rect(left, top, right, bottom, hex(f, 1.0));
        }
        // 격자
        let g = &v["grid"];
        if let Some(gc) = g["color"].as_str() {
            let gcol = hex(gc, 1.0);
            let gw = g["width"].as_f64().unwrap_or(0.6) as f32;
            let axis = g["axis"].as_str().unwrap_or("both");
            if axis != "y" {
                for x in v["xticks"]["at"].as_array().cloned().unwrap_or_default().iter().filter_map(|x| x.as_f64()) {
                    if (xl0.min(xl1)..=xl0.max(xl1)).contains(&x) {
                        cv.line(xs(x), top, xs(x), bottom, gcol, gw, None);
                    }
                }
            }
            if axis != "x" {
                for y in v["yticks"]["at"].as_array().cloned().unwrap_or_default().iter().filter_map(|x| x.as_f64()) {
                    if (y0..=y1).contains(&y) {
                        cv.line(left, ys(y), right, ys(y), gcol, gw, None);
                    }
                }
            }
        }
    }
    // 축 안쪽만 그리게
    let mut m = tiny_skia::Mask::new(cv.pm.width(), cv.pm.height())?;
    let rr = Rect::from_ltrb(left, top, right, bottom)?;
    m.fill_path(&PathBuilder::from_rect(rr), FillRule::Winding, false, Transform::identity());
    let clip_box = (left, top, right, bottom);
    for it in v["items"].as_array().cloned().unwrap_or_default() {
        let clip_on = it["clip"].as_bool().unwrap_or(true);
        cv.clip = if clip_on { Some(m.clone()) } else { None };
        let col = hex(it["color"].as_str().unwrap_or("#FFFFFF"), it["alpha"].as_f64().unwrap_or(1.0) as f32);
        let lw = it["width"].as_f64().unwrap_or(1.0) as f32;
        let dash = dash_of(&it, "dash", lw);
        match it["type"].as_str().unwrap_or("") {
            "rect" => {
                let (x0, x1) = (it["x0"].as_f64()?, it["x1"].as_f64()?);
                let (lo, hi) = (it["lo"].as_f64()?, it["hi"].as_f64()?);
                let (xa, xb, ya, yb) = (xs(x0), xs(x1), ys(hi), ys(lo));
                if it["color"].is_string() {
                    cv.rect(xa, ya, xb, yb, col);
                }
                if let Some(ec) = it["edge"].as_str() {
                    let ew = it["edge_width"].as_f64().unwrap_or(1.0) as f32;
                    let ecol = hex(ec, it["edge_alpha"].as_f64().unwrap_or(1.0) as f32);
                    let ed = dash_of(&it, "edge_dash", ew);
                    let (ya, yb) = (ya.min(yb), ya.max(yb));
                    if yb - ya < 1.5 {
                        cv.rect(xa, ya, xb, yb.max(ya + pt(ew)), ecol);
                    } else {
                        for (a, b, c2, d) in [(xa, ya, xb, ya), (xb, ya, xb, yb), (xb, yb, xa, yb), (xa, yb, xa, ya)] {
                            cv.line(a, b, c2, d, ecol, ew, ed);
                        }
                    }
                }
            }
            "hspan" => {
                let (lo, hi) = (it["lo"].as_f64()?, it["hi"].as_f64()?);
                cv.rect(left, ys(hi), right, ys(lo), col);
            }
            "hline" => {
                let y = ys(it["y"].as_f64()?);
                cv.line(left, y, right, y, col, lw, dash);
            }
            "line" => {
                let pts: Vec<(f32, f32)> = it["pts"].as_array()?.iter().filter_map(|p| Some((xs(p[0].as_f64()?), ys(p[1].as_f64()?)))).collect();
                if pts.len() >= 2 {
                    let mut pb = PathBuilder::new();
                    pb.move_to(pts[0].0, pts[0].1);
                    for p in &pts[1..] {
                        pb.line_to(p.0, p.1);
                    }
                    if let Some(path) = pb.finish() {
                        let w = pt(lw);
                        let cap = match it["cap"].as_str() { Some("butt") => LineCap::Butt, Some("round") => LineCap::Round, _ => LineCap::Square };
                        let mut st = Stroke { width: w, line_cap: cap, line_join: tiny_skia::LineJoin::Round, ..Default::default() };
                        if let Some((on, off)) = dash {
                            st.dash = StrokeDash::new(vec![on * w, off * w], 0.0);
                            st.line_cap = LineCap::Butt;
                        }
                        cv.pm.stroke_path(&path, &paint(col), &st, Transform::identity(), cv.clip.as_ref());
                    }
                }
            }
            "fill" => {
                let xv = it["xs"].as_array()?;
                let (lov, hiv) = (it["lo"].as_array()?, it["hi"].as_array()?);
                if xv.len() >= 2 && lov.len() == xv.len() && hiv.len() == xv.len() {
                    let mut pb = PathBuilder::new();
                    pb.move_to(xs(xv[0].as_f64()?), ys(hiv[0].as_f64()?));
                    for k in 1..xv.len() {
                        pb.line_to(xs(xv[k].as_f64()?), ys(hiv[k].as_f64()?));
                    }
                    for k in (0..xv.len()).rev() {
                        pb.line_to(xs(xv[k].as_f64()?), ys(lov[k].as_f64()?));
                    }
                    pb.close();
                    if let Some(path) = pb.finish() {
                        cv.pm.fill_path(&path, &paint(col), FillRule::Winding, Transform::identity(), cv.clip.as_ref());
                    }
                }
            }
            "marker" => {
                let (x, y) = (xs(it["x"].as_f64()?), ys(it["y"].as_f64()?));
                let r = it["r"].as_f64().unwrap_or(8.0) as f32;
                let shape = it["shape"].as_str().unwrap_or("o");
                let pts: Vec<(f32, f32)> = match shape {
                    "^" => vec![(x, y - r), (x + r, y + r), (x - r, y + r)],      // matplotlib 삼각형 (가로 · 세로 ±r)
                    "v" => vec![(x, y + r), (x + r, y - r), (x - r, y - r)],
                    _ => vec![],
                };
                let ew = it["edge_width"].as_f64().unwrap_or(0.0) as f32;
                if pts.is_empty() {
                    let mut pb = PathBuilder::new();
                    pb.push_circle(x, y, r);
                    if let Some(path) = pb.finish() {
                        cv.pm.fill_path(&path, &paint(col), FillRule::Winding, Transform::identity(), cv.clip.as_ref());
                    }
                } else {
                    cv.poly(&pts, col);
                    if let (Some(ec), true) = (it["edge"].as_str(), ew > 0.0) {
                        for k in 0..pts.len() {
                            let (a, b) = (pts[k], pts[(k + 1) % pts.len()]);
                            cv.line(a.0, a.1, b.0, b.1, hex(ec, 1.0), ew, None);
                        }
                    }
                }
            }
            "text" | "atext" | "ytext" => {
                let (x, y) = match it["type"].as_str()? {
                    "atext" => (left + it["x"].as_f64()? as f32 * (right - left), bottom - it["y"].as_f64()? as f32 * (bottom - top)),
                    "ytext" => (left + it["x"].as_f64()? as f32 * (right - left), ys(it["y"].as_f64()?)),
                    _ => (xs(it["x"].as_f64()?), ys(it["y"].as_f64()?)),
                };
                let keep = cv.clip.take();
                text_block(cv, &it, x, y, if clip_on { Some(clip_box) } else { None });
                cv.clip = keep;
            }
            _ => {}
        }
    }
    cv.clip = None;
    if off {
        return Some(());
    }
    let fc = hex(v["frame"].as_str().unwrap_or("#2A2E39"), 1.0);
    for (a, b, c2, d) in [(left, top, right, top), (left, bottom, right, bottom), (left, top, left, bottom), (right, top, right, bottom)] {
        cv.line(a, b, c2, d, fc, 0.8, None);
    }
    // 눈금 글자 (눈금 선 3.5pt + 간격 3.5pt)
    let gap = pt(7.0);
    let tk = pt(3.5);
    let yt = &v["yticks"];
    let ysz = yt["size"].as_f64().unwrap_or(10.0) as f32;
    let ycol = hex(yt["color"].as_str().unwrap_or("#D1D4DC"), 1.0);
    let side_left = yt["side"].as_str() == Some("left");
    let ylabels = yt["labels"].as_array().cloned().unwrap_or_default();
    for (k, y) in yt["at"].as_array().cloned().unwrap_or_default().iter().enumerate() {
        let Some(y) = y.as_f64() else { continue };
        if !(y0..=y1).contains(&y) {
            continue;
        }
        let py = ys(y);
        let lbl = ylabels.get(k).and_then(|x| x.as_str()).unwrap_or("");
        if side_left {
            cv.line(left - tk, py, left, py, ycol, 0.8, None);
            let tw = Canvas::measure(reg, ysz, lbl);
            put(cv, reg, ysz, left - gap - tw, py, lbl, ycol, "center_baseline");
        } else {
            cv.line(right, py, right + tk, py, ycol, 0.8, None);
            put(cv, reg, ysz, right + gap, py, lbl, ycol, "center_baseline");
        }
    }
    let xt = &v["xticks"];
    let xsz = xt["size"].as_f64().unwrap_or(10.0) as f32;
    let xcol = hex(xt["color"].as_str().unwrap_or("#D1D4DC"), 1.0);
    let xlabels = xt["labels"].as_array().cloned().unwrap_or_default();
    for (k, x) in xt["at"].as_array().cloned().unwrap_or_default().iter().enumerate() {
        let Some(x) = x.as_f64() else { continue };
        if !(xl0.min(xl1)..=xl0.max(xl1)).contains(&x) {
            continue;
        }
        let px = xs(x);
        cv.line(px, bottom, px, bottom + tk, xcol, 0.8, None);
        let lbl = xlabels.get(k).and_then(|x| x.as_str()).unwrap_or("");
        if !lbl.is_empty() {
            let tw = Canvas::measure(reg, xsz, lbl);
            put(cv, reg, xsz, px - tw / 2.0, bottom + gap, lbl, xcol, "top");
        }
    }
    if let Some(t) = v["title"]["text"].as_str() {
        let tv = &v["title"];
        let (r2, b2) = fonts()?;
        let f = if tv["bold"].as_bool().unwrap_or(false) { b2 } else { r2 };
        put(cv, f, tv["size"].as_f64().unwrap_or(12.0) as f32, left, top - pt(6.0), &strip_emoji(t),
            hex(tv["color"].as_str().unwrap_or("#D1D4DC"), 1.0), "baseline");
    }
    Some(())
}
