//! 🗂 웹 화면 파일 (main.py _WebAppMiddleware + Starlette StaticFiles(html=True) 와 같게) - data/rust_static.on 일 때만
//!   /app → web_ui · /uploads → uploads · /trader-os → 플러터 웹 빌드
//!   GET 만 · Range 요청 · 슬래시 없는 폴더 주소는 Python 에게 (드묾)
use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use std::path::{Path, PathBuf};

pub fn on(data: &Path) -> bool {
    data.join("rust_static.on").exists()
}

fn web_app_dir(root: &Path) -> Option<PathBuf> {
    let mut c = vec![];
    if let Ok(e) = std::env::var("TRADEROS_WEB_DIR") {
        if !e.is_empty() {
            c.push(PathBuf::from(e));
        }
    }
    c.push(root.join("web_app"));
    if let Some(p) = root.parent() {
        c.push(p.join("trader-os").join("build").join("web"));
    }
    c.into_iter().find(|d| d.join("index.html").is_file())
}

/// (앞 주소, 폴더)
fn mount(root: &Path, path: &str) -> Option<(&'static str, PathBuf)> {
    for (pre, dir) in [("/trader-os", web_app_dir(root)), ("/uploads", Some(root.join("uploads"))), ("/app", Some(root.join("web_ui")).filter(|d| d.join("index.html").is_file()))] {
        if let Some(d) = dir {
            if path == pre || path.starts_with(&format!("{pre}/")) {
                return Some((pre, d));
            }
        }
    }
    None
}

fn pct_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(x) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).ok()?, 16) {
                out.push(x);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

fn mime(p: &Path) -> String {
    let e = p.extension().and_then(|x| x.to_str()).map(|x| x.to_lowercase()).unwrap_or_default();
    let m = match e.as_str() {
        "html" | "htm" => "text/html", "js" | "mjs" => "text/javascript", "css" => "text/css", "json" => "application/json",
        "png" => "image/png", "jpg" | "jpeg" => "image/jpeg", "gif" => "image/gif", "svg" => "image/svg+xml", "ico" => "image/vnd.microsoft.icon",
        "webp" => "image/webp", "wasm" => "application/wasm", "woff" => "font/woff", "woff2" => "font/woff2", "ttf" => "font/ttf", "otf" => "font/otf",
        "txt" => "text/plain", "webmanifest" => "application/manifest+json", "mp4" => "video/mp4", "pdf" => "application/pdf", "xml" => "application/xml",
        _ => "application/octet-stream",
    };
    if m.starts_with("text/") { format!("{m}; charset=utf-8") } else { m.to_string() }
}

/// Python str(float) - 반올림 없이 가장 짧게
fn py_float(x: f64) -> String {
    let s = format!("{x}");
    if s.contains('.') || s.contains('e') { s } else { format!("{s}.0") }
}

fn http_date(secs: i64) -> String {
    let days = secs.div_euclid(86400);
    let (y, m, d) = crate::lock::civil_from_days(days);
    let wd = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize];
    let mn = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][(m - 1) as usize];
    let r = secs.rem_euclid(86400);
    format!("{wd}, {d:02} {mn} {y:04} {:02}:{:02}:{:02} GMT", r / 3600, r % 3600 / 60, r % 60)
}

fn parse_http_date(s: &str) -> Option<i64> {
    let p: Vec<&str> = s.split_whitespace().collect();
    if p.len() != 6 {
        return None;
    }
    let d: i64 = p[1].parse().ok()?;
    let m = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"].iter().position(|x| *x == p[2])? as i64 + 1;
    let y: i64 = p[3].parse().ok()?;
    let t: Vec<i64> = p[4].split(':').map(|x| x.parse().ok()).collect::<Option<_>>()?;
    Some(crate::lock::days_from_civil(y, m, d) * 86400 + t.first()? * 3600 + t.get(1)? * 60 + t.get(2)?)
}

/// lookup_path - 폴더 밖 · 없는 것 → None
fn lookup(dir: &Path, rel: &[String]) -> Option<(PathBuf, std::fs::Metadata)> {
    let mut p = dir.to_path_buf();
    for c in rel {
        p.push(c);
    }
    let full = std::fs::canonicalize(&p).ok()?;
    let base = std::fs::canonicalize(dir).ok()?;
    if !full.starts_with(&base) {
        return None;
    }
    let md = std::fs::metadata(&full).ok()?;
    Some((full, md))
}

fn no_cache(h: &mut HeaderMap) {
    h.remove("cache-control");
    h.insert("cache-control", HeaderValue::from_static("no-cache"));
}

async fn file_resp(full: &Path, md: &std::fs::Metadata, req: &HeaderMap, status: StatusCode) -> Option<Response> {
    let mt = md.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    let mtf = mt.as_secs() as f64 + mt.subsec_nanos() as f64 * 1e-9;
    let size = md.len();
    let etag = format!("\"{:032x}\"", md5_of(format!("{}-{}", py_float(mtf), size).as_bytes()));
    let lm = http_date(mtf as i64);
    let mut h = HeaderMap::new();
    h.insert("etag", HeaderValue::from_str(&etag).ok()?);
    let not_mod = if let Some(inm) = req.get("if-none-match").and_then(|v| v.to_str().ok()).filter(|v| !v.is_empty()) {
        inm.trim() == "*" || inm.split(',').any(|t| t.trim().trim_start_matches("W/") == etag)
    } else if let Some(ims) = req.get("if-modified-since").and_then(|v| v.to_str().ok()) {
        matches!((parse_http_date(ims), parse_http_date(&lm)), (Some(a), Some(b)) if a >= b)
    } else { false };
    if not_mod && status == StatusCode::OK {
        let mut r = Response::builder().status(304).body(Body::empty()).ok()?;
        *r.headers_mut() = h;
        return Some(r);
    }
    h.insert("content-type", HeaderValue::from_str(&mime(full)).ok()?);
    h.insert("accept-ranges", HeaderValue::from_static("bytes"));
    h.insert("content-length", HeaderValue::from_str(&size.to_string()).ok()?);
    h.insert("last-modified", HeaderValue::from_str(&lm).ok()?);
    let body = tokio::fs::read(full).await.ok()?;
    let mut r = Response::builder().status(status).body(Body::from(body)).ok()?;
    *r.headers_mut() = h;
    Some(r)
}

fn md5_of(b: &[u8]) -> u128 {
    // 작은 MD5 (etag 만들기용 - Starlette 와 같은 값)
    let s: [u32; 64] = [7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
        4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21];
    let k: Vec<u32> = (0..64).map(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32).collect();
    let (mut a0, mut b0, mut c0, mut d0) = (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    let mut msg = b.to_vec();
    let bl = (b.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bl.to_le_bytes());
    for ch in msg.chunks(64) {
        let m: Vec<u32> = (0..16).map(|i| u32::from_le_bytes([ch[i * 4], ch[i * 4 + 1], ch[i * 4 + 2], ch[i * 4 + 3]])).collect();
        let (mut a, mut bb, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((bb & c) | (!bb & d), i),
                1 => ((d & bb) | (!d & c), (5 * i + 1) % 16),
                2 => (bb ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (bb | !d), (7 * i) % 16),
            };
            let f2 = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = bb;
            bb = bb.wrapping_add(f2.rotate_left(s[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(bb);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    out[..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..].copy_from_slice(&d0.to_le_bytes());
    u128::from_be_bytes(out)
}

/// None = Python 에게
pub async fn serve(data: &Path, method: &axum::http::Method, raw_path: &str, req: &HeaderMap) -> Option<Response> {
    if method != axum::http::Method::GET || req.contains_key("range") {
        return None;
    }
    let root = data.parent().unwrap_or(data).to_path_buf();
    let path = pct_decode(raw_path)?;
    let (pre, dir) = mount(&root, &path)?;
    if path == pre {
        let mut r = Response::builder().status(307).body(Body::empty()).ok()?;
        r.headers_mut().insert("location", HeaderValue::from_str(&format!("{pre}/")).ok()?);
        return Some(r);
    }
    let sub = &path[pre.len()..];
    let nc = sub.ends_with('/') || sub.ends_with(".html");
    // normpath (\ 도 나눔 · : 는 드라이브라 거절)
    let mut parts: Vec<String> = vec![];
    let mut escape = false;
    for c in sub.split(['/', '\\']) {
        match c {
            "" | "." => {}
            ".." => { if parts.pop().is_none() { escape = true; } }
            x => parts.push(x.to_string()),
        }
    }
    if sub.contains(':') || sub.contains('\0') {
        return None;
    }
    let found = if escape { None } else { lookup(&dir, &parts) };
    let mut resp = match found {
        Some((full, md)) if md.is_file() => file_resp(&full, &md, req, StatusCode::OK).await?,
        Some((_, md)) if md.is_dir() => {
            let mut ip = parts.clone();
            ip.push("index.html".into());
            match lookup(&dir, &ip) {
                Some((full, md2)) if md2.is_file() => {
                    if !path.ends_with('/') {
                        return None;                     // 슬래시 없는 폴더 → Python (주소를 다시 만듦)
                    }
                    file_resp(&full, &md2, req, StatusCode::OK).await?
                }
                _ => not_found(&dir).await?,
            }
        }
        _ => not_found(&dir).await?,
    };
    // Python 은 없는 파일(HTTPException) 답에는 no-cache 를 안 붙임 (404.html 은 붙임)
    if nc && !(resp.status() == StatusCode::NOT_FOUND && resp.headers().get("etag").is_none()) {
        no_cache(resp.headers_mut());
    }
    Some(resp)
}

async fn not_found(dir: &Path) -> Option<Response> {
    if let Some((full, md)) = lookup(dir, &["404.html".to_string()]) {
        if md.is_file() {
            return file_resp(&full, &md, &HeaderMap::new(), StatusCode::NOT_FOUND).await;
        }
    }
    let mut r = Response::builder().status(404).body(Body::from("Not Found")).ok()?;
    r.headers_mut().insert("content-type", HeaderValue::from_static("text/plain; charset=utf-8"));
    r.headers_mut().insert("content-length", HeaderValue::from_static("9"));
    Some(r)
}

#[cfg(test)]
mod t {
    #[test]
    fn md5() {
        assert_eq!(format!("{:032x}", super::md5_of(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(format!("{:032x}", super::md5_of(b"")), "d41d8cd98f00b204e9800998ecf8427e");
    }
}
