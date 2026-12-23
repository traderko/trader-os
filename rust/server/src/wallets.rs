//! 📥 지갑 입금 알림 (services/wallets.py check_once · loop 를 옮김) - 5분마다
//!   바이낸스 새 입금(완료) · 개인 지갑(주소만) 잔고가 늘면 텔레그램 (settings "wallets.notify", 기본 켬)
//!   바이낸스 키: 관리 화면에서 넣은 것(settings "wallets.binance_enc", Fernet 암호 - services/crypto.py 와 같은 키) → 없으면 .env
//!     키는 메모리에서만 쓰고 어디에도 적지 않음 (로그에도 X)
//!   상태 data/wallets_state.json 은 Rust 가 맡은 동안 Rust 만 씀 · 보내기는 Python 중요도 규칙 그대로 (/internal/send-html, 종류 wallet)
//!   /잔고 명령 · 은행(CODEF) · 오래된 은행 잔액 알림은 그대로 Python

use crate::live::{fc, fsum};
use crate::pyfmt::truthy;
use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
use base64::Engine;
use hmac::{Hmac, Mac};
use serde_json::{json, Map, Value};
use sha2::Sha256;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;

pub static RUNNING: AtomicBool = AtomicBool::new(false);
static TIME_OFFSET: AtomicI64 = AtomicI64::new(0);
const NOTIFY_SEC: u64 = 300;
const STABLE: [&str; 6] = ["USDT", "USDC", "FDUSD", "BUSD", "TUSD", "DAI"];

type Evm = (&'static str, &'static str, &'static [&'static str], &'static str, &'static [(&'static str, &'static str, i32)]);
const EVM: [Evm; 7] = [
    ("bsc", "BSC (BEP20)", &["https://bsc-dataseed.bnbchain.org", "https://bsc-dataseed1.binance.org", "https://bsc-rpc.publicnode.com"], "BNB",
     &[("USDT", "0x55d398326f99059fF775485246999027B3197955", 18), ("USDC", "0x8AC76a51cc950d9822D68b83fE1Ad97B32Cd580d", 18)]),
    ("eth", "Ethereum (ERC20)", &["https://ethereum-rpc.publicnode.com", "https://eth.llamarpc.com", "https://cloudflare-eth.com"], "ETH",
     &[("USDT", "0xdAC17F958D2ee523a2206206994597C13D831ec7", 6), ("USDC", "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48", 6)]),
    ("polygon", "Polygon", &["https://polygon-bor-rpc.publicnode.com", "https://polygon-rpc.com"], "POL",
     &[("USDT", "0xc2132D05D31c914a87C6611C10748AEb04B58e8F", 6), ("USDC", "0x3c499c542cEF5E3811e1192ce70d8cC03d5c3359", 6)]),
    ("arbitrum", "Arbitrum One", &["https://arb1.arbitrum.io/rpc", "https://arbitrum-one-rpc.publicnode.com"], "ETH",
     &[("USDT", "0xFd086bC7CD5C481DCC9C85ebE478A1C0b69FCbb9", 6), ("USDC", "0xaf88d065e77c8cC2239327C5EDb3A432268e5831", 6)]),
    ("base", "Base", &["https://mainnet.base.org", "https://base-rpc.publicnode.com"], "ETH",
     &[("USDC", "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913", 6)]),
    ("optimism", "Optimism", &["https://mainnet.optimism.io", "https://optimism-rpc.publicnode.com"], "ETH",
     &[("USDT", "0x94b008aA00579c1307B0EF2c499aD98a8ce58e58", 6), ("USDC", "0x0b2C639c533813f4Aa9D7837CAf62653d097Ff85", 6)]),
    ("avax", "Avalanche C", &["https://api.avax.network/ext/bc/C/rpc", "https://avalanche-c-chain-rpc.publicnode.com"], "AVAX",
     &[("USDT", "0x9702230A8Ea53601f5cD2dc00fDBc13d4dF4A8c7", 6), ("USDC", "0xB97EF9Ef8734C71904D8002F8b6Bc66Dd9c48a6E", 6)]),
];
const TRON_TOKENS: [(&str, &str, i32); 2] = [("USDT", "TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6t", 6), ("USDC", "TEkxiTehnzSmSe2XqrBj4w32RUN966rdz8", 6)];
const SOL_RPCS: [&str; 2] = ["https://api.mainnet-beta.solana.com", "https://solana-rpc.publicnode.com"];
const SOL_TOKENS: [(&str, &str); 2] = [("USDT", "Es9vMFrzaCERmJfrF4H2FYD4KCoNkY11McCe8BenwNYB"), ("USDC", "EPjFWdd5AufqSSqeM2qJLdkuZRZ4pR4D3pTz7cDhGWv")];

fn evm(net: &str) -> Option<&'static Evm> {
    EVM.iter().find(|e| e.0 == net)
}

fn net_name(net: &str) -> &'static str {
    if let Some(e) = evm(net) {
        return e.1;
    }
    match net {
        "tron" => "TRON (TRC20)",
        "sol" => "Solana",
        "btc" => "Bitcoin",
        _ => "",
    }
}

fn net_key(x: &str) -> &'static str {
    let x = x.trim().to_lowercase();
    if let Some(e) = evm(&x) {
        return e.0;
    }
    match x.as_str() {
        "tron" | "trc20" | "trx" => "tron",
        "sol" | "solana" => "sol",
        "btc" | "bitcoin" => "btc",
        "bep20" | "bnb" => "bsc",
        "erc20" | "ethereum" => "eth",
        "matic" | "pol" => "polygon",
        "arb" => "arbitrum",
        "op" => "optimism",
        "avalanche" => "avax",
        _ => "",
    }
}

fn b58(c: char) -> bool {
    c.is_ascii_alphanumeric() && !matches!(c, '0' | 'O' | 'I' | 'l')
}

fn valid_addr(net: &str, a: &str) -> bool {
    let n = a.chars().count();
    if evm(net).is_some() {
        return n == 42 && a.starts_with("0x") && a[2..].chars().all(|c| c.is_ascii_hexdigit());
    }
    match net {
        "tron" => n == 34 && a.starts_with('T') && a[1..].chars().all(b58),
        "sol" => (32..=44).contains(&n) && a.chars().all(b58),
        "btc" => {
            if let Some(r) = a.strip_prefix("bc1") {
                (11..=71).contains(&r.len()) && r.chars().all(|c| c.is_ascii_digit() && c != '1' || matches!(c, 'a' | 'c'..='h' | 'j'..='n' | 'p'..='z'))
            } else {
                (a.starts_with('1') || a.starts_with('3')) && (26..=35).contains(&n) && a[1..].chars().all(b58)
            }
        }
        _ => false,
    }
}

fn short(a: &str) -> String {
    let c: Vec<char> = a.chars().collect();
    if c.len() > 12 {
        format!("{}…{}", c[..6].iter().collect::<String>(), c[c.len() - 4..].iter().collect::<String>())
    } else {
        a.to_string()
    }
}

fn stable(a: &str) -> bool {
    STABLE.contains(&a)
}

fn amt(asset: &str, v: f64) -> String {
    format!("{} {asset}", fc(v, if stable(asset) { 2 } else { 4 }, false))
}

fn s_of(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => if *b { "True".into() } else { "False".into() },
        o => o.to_string(),
    }
}

// ── 설정 ──
fn settings(data: &Path) -> Value {
    std::fs::read(data.join("settings.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null)
}

struct W {
    net: &'static str,
    addr: String,
    label: String,
}

fn list(raw: &Value) -> Vec<W> {
    let items: Vec<Value> = match raw.get("list") {
        Some(Value::Null) | None => raw.get("bsc").and_then(|v| v.as_array()).cloned().unwrap_or_default().into_iter().map(|w| {
            let mut m = w.as_object().cloned().unwrap_or_default();
            m.insert("network".into(), json!("bsc"));
            Value::Object(m)
        }).collect(),
        Some(v) => v.as_array().cloned().unwrap_or_default(),
    };
    let mut out = vec![];
    for w in items {
        let net = net_key(&s_of(&w["network"]));
        let a = if truthy(w.get("address")) { s_of(&w["address"]) } else { String::new() }.trim().to_string();
        if !net.is_empty() && valid_addr(net, &a) {
            let lb = if truthy(w.get("label")) { s_of(&w["label"]) } else { String::new() };
            out.push(W { net, addr: a, label: lb.trim().chars().take(30).collect() });
        }
    }
    out
}

/// .env 한 줄 값 (python-dotenv 처럼 - 따옴표 · export · 주석)
fn dotenv(root: &Path, key: &str) -> Option<String> {
    let s = std::fs::read_to_string(root.join(".env")).ok()?;
    for line in s.lines() {
        let l = line.trim();
        let l = l.strip_prefix("export ").unwrap_or(l);
        let Some((k, v)) = l.split_once('=') else { continue };
        if k.trim() != key {
            continue;
        }
        let v = v.trim();
        let v = if (v.starts_with('"') && v.ends_with('"') || v.starts_with('\'') && v.ends_with('\'')) && v.len() >= 2 {
            v[1..v.len() - 1].to_string()
        } else {
            v.split(" #").next().unwrap_or("").trim().to_string()
        };
        return Some(v);
    }
    None
}

pub(crate) fn env_or_dotenv(root: &Path, key: &str) -> String {
    std::env::var(key).ok().filter(|x| !x.trim().is_empty()).or_else(|| dotenv(root, key)).unwrap_or_default().trim().to_string()
}

/// Fernet 풀기 (services/crypto.py: .env FERNET_KEY → data/secret.key)
fn fernet_decrypt(data: &Path, token: &str) -> Option<String> {
    let root = data.parent().unwrap_or(data);
    let mut k = env_or_dotenv(root, "FERNET_KEY");
    if k.is_empty() {
        k = std::fs::read_to_string(data.join("secret.key")).ok()?.trim().to_string();
    }
    let e = base64::engine::general_purpose::URL_SAFE;
    let key = e.decode(k.as_bytes()).ok()?;
    if key.len() != 32 {
        return None;
    }
    let raw = e.decode(token.trim().as_bytes()).ok()?;
    if raw.len() < 1 + 8 + 16 + 32 || raw[0] != 0x80 || (raw.len() - 57) % 16 != 0 {
        return None;
    }
    let (body, tag) = raw.split_at(raw.len() - 32);
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(&key[..16]).ok()?;
    m.update(body);
    m.verify_slice(tag).ok()?;
    let iv = &body[9..25];
    let mut ct = body[25..].to_vec();
    let pt = cbc::Decryptor::<aes::Aes128>::new_from_slices(&key[16..], iv).ok()?.decrypt_padded_mut::<Pkcs7>(&mut ct).ok()?;
    String::from_utf8(pt.to_vec()).ok()
}

/// (key, secret) - 관리 화면에서 넣은 것 우선, 없으면 .env
fn binance_keys(data: &Path, raw: &Value) -> Option<(String, String)> {
    if let Some(enc) = raw.get("binance_enc").filter(|v| truthy(Some(v))).map(s_of) {
        if let Some(d) = fernet_decrypt(data, &enc).and_then(|s| serde_json::from_str::<Value>(&s).ok()) {
            if truthy(d.get("key")) && truthy(d.get("secret")) {
                return Some((s_of(&d["key"]), s_of(&d["secret"])));
            }
        }
    }
    let root = data.parent().unwrap_or(data);
    let (k, s) = (env_or_dotenv(root, "BINANCE_API_KEY"), env_or_dotenv(root, "BINANCE_API_SECRET"));
    (!k.is_empty() && !s.is_empty()).then_some((k, s))
}

/// 시험용: TRADEROS_WL_FAKE=http://127.0.0.1:포트 → https://호스트/… 를 그 주소/호스트/… 로
fn u(url: &str) -> String {
    match std::env::var("TRADEROS_WL_FAKE") {
        Ok(f) if !f.is_empty() => url.replacen("https://", &format!("{f}/"), 1),
        _ => url.to_string(),
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn hexs(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

// ── 바이낸스 입금 내역 (읽기 전용 키) ──
async fn deposits(http: &reqwest::Client, key: &str, secret: &str) -> Result<Vec<Value>, String> {
    for attempt in 0..2 {
        let q = format!("limit=10&timestamp={}&recvWindow=10000", now_ms() + TIME_OFFSET.load(Ordering::SeqCst));
        let mut m = <Hmac<Sha256> as Mac>::new_from_slice(secret.as_bytes()).map_err(|_| "키".to_string())?;
        m.update(q.as_bytes());
        let sig = hexs(&m.finalize().into_bytes());
        let r = http.get(u(&format!("https://api.binance.com/sapi/v1/capital/deposit/hisrec?{q}&signature={sig}")))
            .header("X-MBX-APIKEY", key).timeout(Duration::from_secs(15)).send().await.map_err(|e| format!("{e}"))?;
        let st = r.status().as_u16();
        let body = r.text().await.unwrap_or_default();
        if st == 200 {
            return serde_json::from_str::<Value>(&body).map(|v| v.as_array().cloned().unwrap_or_default()).map_err(|e| format!("{e}"));
        }
        if attempt == 0 && body.contains("\"code\":-1021") {     // 이 PC 시계가 어긋남 → 바이낸스 시각에 맞춰 다시
            let t = http.get(u("https://api.binance.com/api/v3/time")).timeout(Duration::from_secs(10)).send().await.map_err(|e| format!("{e}"))?
                .json::<Value>().await.map_err(|e| format!("{e}"))?["serverTime"].as_i64().unwrap_or(0);
            TIME_OFFSET.store(t - now_ms(), Ordering::SeqCst);
            continue;
        }
        return Err(format!("바이낸스 응답 {st}"));
    }
    Err("바이낸스 시각 맞추기 실패".into())
}

// ── 개인 지갑 (주소만) ──
async fn rpc(http: &reqwest::Client, urls: &[&str], calls: &[(&str, Value)]) -> Result<Vec<Value>, String> {
    let body: Vec<Value> = calls.iter().enumerate().map(|(i, (m, p))| json!({"jsonrpc": "2.0", "id": i, "method": m, "params": p})).collect();
    let mut err = String::new();
    for url in urls {
        let r = async {
            let r = http.post(u(url)).json(&body).timeout(Duration::from_secs(10)).send().await.map_err(|e| format!("{e}"))?;
            if !r.status().is_success() {
                return Err(format!("{}", r.status()));
            }
            let mut res = r.json::<Value>().await.map_err(|e| format!("{e}"))?.as_array().cloned().ok_or("응답")?;
            res.sort_by_key(|x| x["id"].as_i64().unwrap_or(0));
            if res.len() != calls.len() || res.iter().any(|x| x.get("error").is_some()) {
                return Err("노드 오류".to_string());
            }
            Ok(res.into_iter().map(|mut x| x["result"].take()).collect::<Vec<Value>>())
        }.await;
        match r {
            Ok(v) => return Ok(v),
            Err(e) => err = e,
        }
    }
    Err(format!("노드 연결 실패: {err}"))
}

/// 0x… 숫자 (Python int(x, 16) - "0x" 처럼 숫자가 없으면 실패)
fn hex_u(v: &Value) -> Result<u128, String> {
    let s = v.as_str().unwrap_or("0x0");
    let h = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
    if h.is_empty() {
        return Err(format!("invalid literal for int() with base 16: '{s}'"));
    }
    let t = h.trim_start_matches('0');
    if t.is_empty() {
        return Ok(0);
    }
    u128::from_str_radix(t, 16).map_err(|e| format!("{e}"))
}

/// 정수 ÷ 10^dec 를 Python 처럼 정확히 (int / int → 가장 가까운 실수)
fn div10(n: u128, dec: i32) -> f64 {
    format!("{n}e-{dec}").parse().unwrap_or(0.0)
}

fn int_of(v: &Value) -> u128 {
    match v {
        Value::Number(n) => n.as_u64().map(|x| x as u128).unwrap_or(0),
        Value::String(s) => s.trim().parse::<u128>().unwrap_or(0),
        _ => 0,
    }
}

async fn balances(http: &reqwest::Client, w: &W) -> Result<Vec<(String, f64)>, String> {
    let a = w.addr.as_str();
    if let Some((_, _, urls, native, tokens)) = evm(w.net) {
        let mut calls = vec![("eth_getBalance", json!([a, "latest"]))];
        for (_, t, _) in tokens.iter() {
            calls.push(("eth_call", json!([{"to": t, "data": format!("0x70a08231{:0>64}", a[2..].to_lowercase())}, "latest"])));
        }
        let res = rpc(http, urls, &calls).await?;
        let mut out = vec![(native.to_string(), hex_u(&res[0])? as f64 / 1e18)];
        for (i, (name, _, dec)) in tokens.iter().enumerate() {
            let v = if res[i + 1].as_str().map(|x| x.is_empty()).unwrap_or(true) { json!("0x0") } else { res[i + 1].clone() };
            out.push((name.to_string(), div10(hex_u(&v)?, *dec)));
        }
        return Ok(out);
    }
    match w.net {
        "tron" => {
            let r = http.get(u(&format!("https://api.trongrid.io/v1/accounts/{a}"))).timeout(Duration::from_secs(10)).send().await.map_err(|e| format!("{e}"))?;
            if !r.status().is_success() {
                return Err(format!("{}", r.status()));
            }
            let j: Value = r.json().await.map_err(|e| format!("{e}"))?;
            let d = j["data"].as_array().and_then(|x| x.first()).cloned().unwrap_or(json!({}));
            let mut trc = Map::new();
            for x in d["trc20"].as_array().cloned().unwrap_or_default() {
                if let Value::Object(m) = x {
                    trc.extend(m);
                }
            }
            let mut out = vec![("TRX".to_string(), int_of(&d["balance"]) as f64 / 1e6)];
            for (name, c, dec) in TRON_TOKENS {
                out.push((name.to_string(), div10(int_of(trc.get(c).unwrap_or(&Value::Null)), dec)));
            }
            Ok(out)
        }
        "sol" => {
            let mut calls = vec![("getBalance", json!([a]))];
            for (_, mint) in SOL_TOKENS {
                calls.push(("getTokenAccountsByOwner", json!([a, {"mint": mint}, {"encoding": "jsonParsed"}])));
            }
            let res = rpc(http, &SOL_RPCS, &calls).await?;
            let mut out = vec![("SOL".to_string(), int_of(&res[0]["value"]) as f64 / 1e9)];
            for ((name, _), r) in SOL_TOKENS.iter().zip(res[1..].iter()) {
                let v = r["value"].as_array().cloned().unwrap_or_default();
                out.push((name.to_string(), fsum(v.iter().map(|x| x["account"]["data"]["parsed"]["info"]["tokenAmount"]["uiAmount"].as_f64().unwrap_or(0.0)))));
            }
            Ok(out)
        }
        _ => {
            let r = http.get(u(&format!("https://mempool.space/api/address/{a}"))).timeout(Duration::from_secs(10)).send().await.map_err(|e| format!("{e}"))?;
            if !r.status().is_success() {
                return Err(format!("{}", r.status()));
            }
            let j: Value = r.json().await.map_err(|e| format!("{e}"))?;
            let sat: i64 = ["chain_stats", "mempool_stats"].iter().map(|k| j[k]["funded_txo_sum"].as_i64().unwrap_or(0) - j[k]["spent_txo_sum"].as_i64().unwrap_or(0)).sum();
            Ok(vec![("BTC".to_string(), sat as f64 / 1e8)])
        }
    }
}

fn state_path(data: &Path) -> PathBuf {
    data.join("wallets_state.json")
}

/// 한 번 확인 - 첫 실행은 기준만 저장
pub async fn check_once(data: &Path, http: &reqwest::Client, py: &str) {
    let raw = settings(data)["wallets"].clone();
    let raw = if raw.is_object() { raw } else { json!({}) };
    if raw.get("notify").map(|v| truthy(Some(v))) == Some(false) {
        return;
    }
    let lst = list(&raw);
    let keys = binance_keys(data, &raw);
    if keys.is_none() && lst.is_empty() {
        return;
    }
    let (bn, ws) = tokio::join!(
        async {
            match &keys {
                Some((k, s)) => deposits(http, k, s).await.ok(),
                None => None,
            }
        },
        futures_join(http, &lst)
    );
    let mut st: Map<String, Value> = std::fs::read(state_path(data)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let first = st.is_empty();
    let mut msgs = vec![];
    if let Some(deps) = bn {
        let had = st.contains_key("bn_seen");
        let mut seen: Vec<String> = st.get("bn_seen").and_then(|v| v.as_array()).map(|a| a.iter().map(s_of).collect()).unwrap_or_default();
        for d in &deps {
            let id = if truthy(d.get("id")) { s_of(&d["id"]) } else { d.get("txId").filter(|v| !v.is_null()).map(s_of).unwrap_or_else(|| "None".into()) };
            let done = d["status"].as_i64().or_else(|| d["status"].as_str().and_then(|x| x.parse().ok())).unwrap_or(0) == 1;
            if done && !seen.contains(&id) {
                seen.push(id);
                if !first && had {
                    let a = d["amount"].as_f64().or_else(|| d["amount"].as_str().and_then(|x| x.parse().ok())).unwrap_or(0.0);
                    msgs.push(format!("📥 <b>바이낸스 입금 도착</b>  +{} ({})", amt(&s_of(&d["coin"]), a), s_of(&d["network"])));
                }
            }
        }
        let n = seen.len();
        st.insert("bn_seen".into(), json!(seen[n.saturating_sub(50)..].to_vec()));
    }
    let mut bal: Map<String, Value> = match st.get("wallets").and_then(|v| v.as_object()).filter(|m| !m.is_empty()) {
        Some(m) => m.clone(),
        None => st.get("bsc").and_then(|v| v.as_object()).map(|m| m.iter().map(|(k, v)| (format!("bsc:{k}"), v.clone())).collect()).unwrap_or_default(),
    };
    for (w, r) in lst.iter().zip(ws) {
        let Ok(vals) = r else { continue };
        let now: Vec<(String, f64)> = vals.into_iter().filter(|(a, v)| *v > if stable(a) { 0.005 } else { 1e-8 }).collect();
        let wkey = format!("{}:{}", w.net, w.addr.to_lowercase());
        if let Some(old) = bal.get(&wkey).filter(|v| !v.is_null()) {
            let label = if w.label.is_empty() { short(&w.addr) } else { w.label.clone() };
            for (asset, a) in &now {
                let up = a - old.get(asset).and_then(|v| v.as_f64()).unwrap_or(0.0);
                if up > if stable(asset) { 0.01 } else { 0.0001 } {
                    msgs.push(format!("📥 <b>{} 지갑 입금</b> · {label}  +{} (잔고 {})", net_name(w.net), amt(asset, up), amt(asset, *a)));
                }
            }
        }
        bal.insert(wkey, Value::Object(now.into_iter().map(|(k, v)| (k, json!(v))).collect()));
    }
    st.insert("wallets".into(), Value::Object(bal));
    st.remove("bsc");
    let tmp = data.join("wallets_state.json.rs.tmp");
    if std::fs::write(&tmp, serde_json::to_vec(&st).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, state_path(data));
    }
    for m in msgs {
        let nc = crate::notify::Ctx { data, http, py };
        if !crate::notify::html(&nc, Some("wallet"), &m, &json!({})).await {
            let _ = http.post(format!("{py}/internal/send-html")).json(&json!({"kind": "wallet", "text": m, "markup": {}})).timeout(Duration::from_secs(30)).send().await;
        }
    }
}

async fn futures_join(http: &reqwest::Client, lst: &[W]) -> Vec<Result<Vec<(String, f64)>, String>> {
    join_all(lst.iter().map(|w| balances(http, w)).collect()).await      // 지갑은 몇 개뿐 - 동시에 묻기
}

async fn join_all<F: std::future::Future>(fs: Vec<F>) -> Vec<F::Output> {
    let mut pinned: Vec<std::pin::Pin<Box<F>>> = fs.into_iter().map(Box::pin).collect();
    let mut out: Vec<Option<F::Output>> = (0..pinned.len()).map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut all = true;
        for (i, f) in pinned.iter_mut().enumerate() {
            if out[i].is_none() {
                match f.as_mut().poll(cx) {
                    std::task::Poll::Ready(v) => out[i] = Some(v),
                    std::task::Poll::Pending => all = false,
                }
            }
        }
        if all { std::task::Poll::Ready(()) } else { std::task::Poll::Pending }
    }).await;
    out.into_iter().map(|x| x.unwrap()).collect()
}

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_wallets.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(std::env::var("TRADEROS_WL_WAIT").ok().and_then(|x| x.parse().ok()).unwrap_or(90))).await;
    loop {
        check_once(&data, &http, &py).await;
        tokio::time::sleep(Duration::from_secs(NOTIFY_SEC)).await;
    }
}
