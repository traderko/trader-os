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
pub(crate) fn settings(data: &Path) -> Value {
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
pub(crate) fn fernet_decrypt(data: &Path, token: &str) -> Option<String> {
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

/// Fernet 잠그기 (services/crypto.py CryptoService.encrypt) - 키가 없으면 None (Python 이 새로 만듦)
pub(crate) fn fernet_encrypt(data: &Path, text: &str) -> Option<String> {
    use aes::cipher::BlockEncryptMut;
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
    let mut iv = [0u8; 16];
    getrandom::getrandom(&mut iv).ok()?;
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let ct = cbc::Encryptor::<aes::Aes128>::new_from_slices(&key[16..], &iv).ok()?.encrypt_padded_vec_mut::<Pkcs7>(text.as_bytes());
    let mut body = vec![0x80u8];
    body.extend_from_slice(&ts.to_be_bytes());
    body.extend_from_slice(&iv);
    body.extend_from_slice(&ct);
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(&key[..16]).ok()?;
    m.update(&body);
    body.extend_from_slice(&m.finalize().into_bytes());
    Some(e.encode(body))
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
            if !crate::nopy() { let _ = http.post(format!("{py}/internal/send-html")).json(&json!({"kind": "wallet", "text": m, "markup": {}})).timeout(Duration::from_secs(30)).send().await; }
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

// ── 💰 텔레그램 /잔고 보기 (services/wallets.py cmd · summary · text) ──
//   새로 조회해서 보여 주기 · /잔고 목록 만 - 추가 · 삭제 · 은행 · 알림(settings.json 쓰기)은 Python
//   은행(CODEF)은 새로 불러야 하면(10분 지남) Python (하루 100회 제한 · banks_state.json 쓰기) · 오류 글을 똑같이 못 만드는 경우도 Python

enum Sig {
    Msg(String),
    Py,
}

fn first_n(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// wallets._signed - 오류 글은 Python 과 같은 것만 (연결 오류 등은 Py)
async fn signed(http: &reqwest::Client, key: &str, secret: &str, method: &str, path: &str, params: &str) -> Result<Value, Sig> {
    for attempt in 0..2 {
        let q = format!("{params}{}timestamp={}&recvWindow=10000", if params.is_empty() { "" } else { "&" }, now_ms() + TIME_OFFSET.load(Ordering::SeqCst));
        let mut m = <Hmac<Sha256> as Mac>::new_from_slice(secret.as_bytes()).map_err(|_| Sig::Py)?;
        m.update(q.as_bytes());
        let sig = hexs(&m.finalize().into_bytes());
        let url = u(&format!("https://api.binance.com{path}?{q}&signature={sig}"));
        let rb = if method == "POST" { http.post(url) } else { http.get(url) };
        let r = rb.header("X-MBX-APIKEY", key).timeout(Duration::from_secs(15)).send().await.map_err(|_| Sig::Py)?;
        let st = r.status().as_u16();
        let text = r.text().await.map_err(|_| Sig::Py)?;
        if st == 200 {
            return serde_json::from_str(&text).map_err(|_| Sig::Py);
        }
        let body = first_n(&text, 300);
        if attempt == 0 && body.contains("\"code\":-1021") {
            let t = http.get(u("https://api.binance.com/api/v3/time")).timeout(Duration::from_secs(10)).send().await.map_err(|_| Sig::Py)?
                .json::<Value>().await.map_err(|_| Sig::Py)?;
            let t = t.get("serverTime").and_then(|v| v.as_i64()).ok_or(Sig::Py)?;
            TIME_OFFSET.store(t - now_ms(), Ordering::SeqCst);
            continue;
        }
        if body.contains("\"code\":-2015") || body.contains("\"code\":-2014") {
            return Err(Sig::Msg("API 키가 맞지 않거나, 이 서버 IP 가 키의 허용 IP 에 없습니다".into()));
        }
        return Err(Sig::Msg(format!("바이낸스 응답 {st}: {body}")));
    }
    Err(Sig::Msg("바이낸스 시각 맞추기 실패".into()))
}

async fn prices(http: &reqwest::Client) -> std::collections::HashMap<String, f64> {
    let mut out = std::collections::HashMap::new();
    let Ok(r) = http.get(u("https://api.binance.com/api/v3/ticker/price")).timeout(Duration::from_secs(10)).send().await else { return out };
    if !r.status().is_success() {
        return out;
    }
    let Ok(Value::Array(a)) = r.json::<Value>().await else { return out };
    for x in a {
        let (Some(s), Some(p)) = (x.get("symbol").and_then(|v| v.as_str()), x.get("price").and_then(|v| crate::pyfmt::float(v))) else { return std::collections::HashMap::new() };
        let Ok(p) = p else { return std::collections::HashMap::new() };
        out.insert(s.to_string(), p);
    }
    out
}

async fn krw_rate(http: &reqwest::Client) -> Option<f64> {
    let r = http.get(u("https://api.upbit.com/v1/ticker?markets=KRW-USDT")).timeout(Duration::from_secs(10)).send().await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    let v: Value = r.json().await.ok()?;
    match crate::pyfmt::float(v.get(0)?.get("trade_price")?)? { Ok(x) => Some(x), Err(()) => None }
}

fn usdt_of(asset: &str, amount: f64, px: &std::collections::HashMap<String, f64>) -> Option<f64> {
    if stable(asset) {
        return Some(amount);
    }
    px.get(&format!("{asset}USDT")).filter(|p| **p != 0.0).map(|p| amount * p)
}

struct Asset {
    asset: String,
    amount: f64,
    usdt: Option<f64>,
    wh: Vec<&'static str>,      // 바이낸스: 현물 · 펀딩 (관리 화면 JSON 용)
}

struct Bn {
    ok: bool,
    error: String,
    assets: Vec<Asset>,
    total: f64,
    deps: Vec<(i64, String, String, f64)>,      // 완료된 입금 (시각, 코인, 네트워크, 양)
    deps_json: Vec<Value>,                      // 입금 전부 (관리 화면 JSON - Python binance() 의 deposits 모양)
    configured: bool,
}

fn fl(v: Option<&Value>) -> Option<f64> {
    match v {
        None | Some(Value::Null) => Some(0.0),
        Some(x) if !truthy(Some(x)) => Some(0.0),
        Some(x) => match crate::pyfmt::float(x)? { Ok(f) => Some(f), Err(()) => None },
    }
}

async fn binance_view(data: &Path, http: &reqwest::Client, raw: &Value, px: &std::collections::HashMap<String, f64>) -> Option<Bn> {
    let mut out = Bn { ok: false, error: String::new(), assets: vec![], total: 0.0, deps: vec![], deps_json: vec![], configured: false };
    let Some((k, s)) = binance_keys(data, raw) else {
        out.error = "키 없음 (관리 화면 '지갑' 탭에서 넣으세요)".into();
        return Some(out);
    };
    out.configured = true;
    let (a, b, c) = tokio::join!(signed(http, &k, &s, "GET", "/api/v3/account", "omitZeroBalances=true"),
                                 signed(http, &k, &s, "POST", "/sapi/v1/asset/get-funding-asset", ""),
                                 signed(http, &k, &s, "GET", "/sapi/v1/capital/deposit/hisrec", "limit=10"));
    let errs: Vec<&Sig> = [&a, &b, &c].into_iter().filter_map(|r| r.as_ref().err()).collect();
    if !errs.is_empty() {
        if errs.len() > 1 || errs.iter().any(|e| matches!(e, Sig::Py)) {
            return None;                               // 어느 오류가 먼저일지 애매 · 글이 다름 → Python
        }
        if let Sig::Msg(m) = errs[0] {
            out.error = first_n(m, 200);
        }
        return Some(out);
    }
    let (spot, funding, deps) = (a.ok()?, b.ok()?, c.ok()?);
    if !spot.is_object() {
        return None;
    }
    let mut amounts: Vec<(String, f64, Vec<&'static str>)> = vec![];
    let spot_rows = match spot.get("balances") { Some(Value::Array(x)) => x.clone(), Some(x) if !truthy(Some(x)) => vec![], None => vec![], _ => return None };
    let fund_rows = match &funding { Value::Array(x) => x.clone(), x if !truthy(Some(x)) => vec![], _ => return None };
    for (where_, rows, keys) in [("현물", spot_rows, &["free", "locked"][..]), ("펀딩", fund_rows, &["free", "locked", "freeze", "withdrawing"][..])] {
        for bb in rows {
            let mut vs = vec![];
            for kk in keys {
                vs.push(fl(bb.get(*kk))?);
            }
            let amt_v = fsum(vs);
            if amt_v > 0.0 {
                let asset = bb.get("asset").and_then(|v| v.as_str())?.to_string();
                match amounts.iter_mut().find(|x| x.0 == asset) {
                    Some(x) => { x.1 += amt_v; x.2.push(where_) }
                    None => amounts.push((asset, amt_v, vec![where_])),
                }
            }
        }
    }
    let mut assets: Vec<Asset> = amounts.into_iter().map(|(a, v, wh)| Asset { usdt: usdt_of(&a, v, px), asset: a, amount: v, wh }).collect();
    assets.sort_by(|x, y| (-(x.usdt.unwrap_or(0.0))).partial_cmp(&-(y.usdt.unwrap_or(0.0))).unwrap_or(std::cmp::Ordering::Equal));
    out.total = fsum(assets.iter().map(|x| x.usdt.unwrap_or(0.0)));
    out.assets = assets;
    let dl = match &deps { Value::Array(x) => x.clone(), x if !truthy(Some(x)) => vec![], _ => return None };
    for d in dl {
        let st = match d.get("status") { None => 0, Some(v) => match crate::pyfmt::int(v)? { Ok(i) => i, Err(()) => return None } };
        let t = match d.get("insertTime") { Some(v) if truthy(Some(v)) => match crate::pyfmt::int(v)? { Ok(i) => i, Err(()) => return None }, _ => 0 };
        let amt_v = fl(d.get("amount"))?;
        let id = match d.get("id") { Some(v) if truthy(Some(v)) => crate::settings::py_str(v), _ => match d.get("txId") { None | Some(Value::Null) => "None".into(), Some(v) => crate::settings::py_str(v) } };
        out.deps_json.push(json!({"id": id, "coin": d.get("coin").cloned().unwrap_or(Value::Null), "network": d.get("network").cloned().unwrap_or(Value::Null),
                                  "amount": amt_v, "time": t.div_euclid(1000), "done": st == 1}));
        if st == 1 {
            out.deps.push((t.div_euclid(1000), crate::settings::py_str(d.get("coin").unwrap_or(&Value::Null)), crate::settings::py_str(d.get("network").unwrap_or(&Value::Null)), amt_v));
        }
    }
    out.ok = true;
    Some(out)
}

struct Wv {
    net: &'static str,
    addr: String,
    label: String,
    assets: Vec<Asset>,
    total: f64,
}

struct Mv {
    num: String,
    ok: bool,
    equity: f64,
    cur: String,
    bal: f64,
    margin: f64,
}

struct Bk {
    name: String,
    amount: f64,
    source: &'static str,
    at: f64,
    ok: bool,
    error: String,
}

fn now_f() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// banks.summary(force=True) - 저장된 결과만 읽어도 되면 Some · CODEF 를 새로 불러야 하면 None (Python)
fn banks_view(data: &Path, st: &Value) -> Option<Vec<Bk>> {
    let raw = match st.get("banks") { None | Some(Value::Null) => json!({}), Some(v) if !truthy(Some(v)) => json!({}), Some(v @ Value::Object(_)) => v.clone(), _ => return None };
    if !truthy(raw.get("hook_token")) {
        return None;                                   // cfg() 가 hook_token 을 만들어 저장함 → Python
    }
    let state: Value = match std::fs::read(data.join("banks_state.json")) {
        Ok(b) => match serde_json::from_slice::<Value>(&b) { Ok(v @ Value::Object(_)) => v, Ok(_) => return None, Err(_) => json!({}) },
        Err(_) => json!({}),
    };
    if !truthy(state.get("ended")) && truthy(raw.get("orgs")) && truthy(raw.get("connected_enc")) && truthy(raw.get("codef_enc")) {
        let dec = |k: &str| -> Option<Value> { fernet_decrypt(data, raw.get(k)?.as_str()?).and_then(|s| serde_json::from_str::<Value>(&s).ok()) };
        let conn = dec("connected_enc");
        let keys = dec("codef_enc");
        let has = |v: &Option<Value>, k: &str| -> Option<bool> {
            match v { None | Some(Value::Null) => Some(false), Some(Value::Object(m)) => Some(truthy(m.get(k))), _ => None }
        };
        if has(&conn, "id")? && has(&keys, "client_id")? {
            let at = match state.get("at") { None => 0.0, Some(v) => v.as_f64()? };
            if now_f() - at >= 600.0 {
                return None;                           // CODEF 를 새로 부를 차례 → Python
            }
        }
    }
    let mut out = vec![];
    let at = match state.get("at") { None => 0.0, Some(v) => v.as_f64()? };
    for b in state.get("banks").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
        let name = b.get("name")?.as_str()?.to_string();
        let amount = match b.get("amount") { None => 0.0, Some(v) => v.as_f64()? };
        let ok = match b.get("ok") { None => true, Some(v) => truthy(Some(v)) };
        let error = match b.get("error") { None => String::new(), Some(Value::String(s)) => s.clone(), Some(_) => return None };
        out.push(Bk { name, amount, source: "codef", at, ok, error });
    }
    for m in raw.get("manual").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
        let Value::Object(m) = m else { return None };
        let name = match m.get("name") { None => String::new(), Some(Value::String(s)) => s.clone(), Some(_) => return None };
        let amount = fl(m.get("amount"))?;
        let at_m = match m.get("at") { Some(v) if truthy(Some(v)) => match crate::pyfmt::int(v)? { Ok(i) => i as f64, Err(()) => return None }, _ => 0.0 };
        let via = m.get("via").filter(|v| truthy(Some(v))).map(|v| crate::settings::py_str(v)).unwrap_or_default();
        out.push(Bk { name, amount, source: if via == "알림" { "notify" } else { "manual" }, at: at_m, ok: true, error: String::new() });
    }
    Some(out)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

fn mdhm_kst(t: i64) -> String {
    let s = t + 9 * 3600;
    let (_, m, d) = crate::lock::civil_from_days(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    format!("{m:02}/{d:02} {:02}:{:02}", r / 3600, r % 3600 / 60)
}

fn asset_lines(assets: &[Asset]) -> Vec<String> {
    assets.iter().map(|a| format!("   {}{}", amt(&a.asset, a.amount),
                                  match a.usdt { Some(v) if !stable(&a.asset) => format!(" ≈ {}", fc(v, 2, false)), _ => String::new() })).collect()
}

/// 잠금을 켠 MT5 계좌의 평가금 (wallets._mt5) - None = Python 에게
async fn mt5_list(data: &Path, http: &reqwest::Client) -> Option<Vec<Mv>> {
    let d = data.to_path_buf();
    let accs: Vec<(i64, String)> = tokio::task::spawn_blocking(move || -> Option<Vec<(i64, String)>> {
        let c = rusqlite::Connection::open_with_flags(d.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        let mut q = c.prepare("SELECT id, account_number FROM accounts WHERE lock_enabled = 1 ORDER BY id").ok()?;
        let v = q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
        v.into_iter().map(|(a, n)| n.map(|n| (a, n))).collect()
    }).await.ok().flatten()?;
    let v = join_all(accs.iter().map(|(aid, num)| {
        let (aid, num) = (*aid, num.clone());
        async move {
            match crate::gd::wget(http, aid, "/account-info", 5).await {
                Some(info) => {
                    crate::equity::observe(aid, &info);
                    let cur = match info.get("currency") { Some(Value::String(s)) if !s.is_empty() => Some(s.clone()), Some(v) if !truthy(Some(v)) => Some("USD".into()), None => Some("USD".into()), _ => None };
                    let eq = fl(info.get("equity"));
                    match (cur, eq, fl(info.get("balance")), fl(info.get("margin"))) { (Some(c), Some(e), Some(b), Some(m)) => Some(Mv { num, ok: true, equity: e, cur: c, bal: b, margin: m }), _ => None }
                }
                None => Some(Mv { num, ok: false, equity: 0.0, cur: String::new(), bal: 0.0, margin: 0.0 }),
            }
        }
    }).collect()).await;
    v.into_iter().collect()
}

/// 전체 글 - None = Python 에게
async fn view_text(data: &Path, http: &reqwest::Client) -> Option<String> {
    // 🏦 은행 - CODEF 를 새로 부를 차례면 Rust 가 부르고 (banks.refresh_codef · src/codef.rs), hook_token 이 없으면 만듦 (banks.cfg)
    if !data.join("rust_codef.off").exists() {
        crate::codef::refresh(data, http, true).await?;          // summary(refresh=True) → banks.summary(force=True)
        let st0 = settings(data);
        let need = match st0.get("banks") { Some(Value::Object(m)) => !truthy(m.get("hook_token")), None | Some(Value::Null) => true, Some(v) => !truthy(Some(v)) };
        if need {
            crate::codef::cfg(data)?;
        }
    }
    let st = settings(data);
    let raw = match st.get("wallets") { Some(v @ Value::Object(_)) => v.clone(), None | Some(Value::Null) => json!({}), Some(v) if !truthy(Some(v)) => json!({}), _ => return None };
    let banks = banks_view(data, &st)?;
    let lst = list(&raw);
    let px = prices(http).await;
    let mt5_f = mt5_list(data, http);
    let wal_f = join_all(lst.iter().map(|w| balances(http, w)).collect());
    let (bn, krw, mt5, wres) = tokio::join!(binance_view(data, http, &raw, &px), krw_rate(http), mt5_f, wal_f);
    let bn = bn?;
    let mt5: Vec<Mv> = mt5?;
    let mut ws: Vec<Wv> = vec![];
    for (w, r) in lst.iter().zip(wres) {
        let vals = r.ok()?;                           // 지갑 오류 글은 Python 과 다름 → Python
        let mut assets = vec![];
        for (a, v) in vals {
            if v > if stable(&a) { 0.005 } else { 1e-8 } {
                assets.push(Asset { usdt: usdt_of(&a, v, &px), asset: a, amount: v, wh: vec![] });
            }
        }
        let total = fsum(assets.iter().map(|x| x.usdt.unwrap_or(0.0)));
        let label = if w.label.is_empty() { short(&w.addr) } else { w.label.clone() };
        ws.push(Wv { net: w.net, addr: w.addr.clone(), label, assets, total });
    }
    let total = (if bn.ok { bn.total } else { 0.0 }) + fsum(ws.iter().map(|w| w.total));
    let mt5_total = fsum(mt5.iter().filter(|m| m.ok).map(|m| m.equity));
    let bank_krw = fsum(banks.iter().map(|b| b.amount));
    let bank_usdt = match krw { Some(k) if k != 0.0 => bank_krw / k, _ => 0.0 };
    let grand = total + mt5_total + bank_usdt;
    let n2 = |v: f64| fc(v, 2, false);
    let mut l: Vec<String> = vec!["💰 <b>지갑 잔고</b>".into(), String::new()];
    if bn.ok {
        l.push(format!("<b>바이낸스</b>  {} USDT", n2(bn.total)));
        l.extend(asset_lines(&bn.assets[..bn.assets.len().min(6)]));
    } else {
        l.push(format!("<b>바이낸스</b>  {}", esc(&bn.error)));
    }
    for w in &ws {
        l.push(String::new());
        let name = esc(&w.label) + &if w.label != short(&w.addr) { format!(" ({})", short(&w.addr)) } else { String::new() };
        l.push(format!("<b>{} · {name}</b>  {} USDT", esc(net_name(w.net)), n2(w.total)));
        let al = asset_lines(&w.assets);
        if al.is_empty() { l.push("   비어 있음".into()) } else { l.extend(al) }
    }
    if !mt5.is_empty() {
        l.push(String::new());
        l.push(format!("<b>MT5 평가금(증거금)</b>  {}", n2(mt5_total)));
        for m in &mt5 {
            l.push(format!("   {}  {}", esc(&m.num), if m.ok { format!("{} {}", n2(m.equity), esc(&m.cur)) } else { "MT5 연결 안 됨".into() }));
        }
    }
    let now = now_f();
    if !banks.is_empty() {
        l.push(String::new());
        l.push(format!("<b>은행 (원화)</b>  {}원", fc(bank_krw, 0, false)));
        for x in &banks {
            let when = if x.at != 0.0 {
                let age = (now - x.at).trunc() as i64;
                if age < 3600 { format!("{}분 전", age.div_euclid(60)) } else if age < 86400 { format!("{}시간 전", age.div_euclid(3600)) } else { format!("{}일 전", age.div_euclid(86400)) }
            } else { String::new() };
            let tag = match x.source { "manual" => "직접 입력", "notify" => "폰 알림", _ => "자동" };
            l.push(format!("   {}  {}원  <i>({tag}{})</i>{}", esc(&x.name), fc(x.amount, 0, false), if when.is_empty() { String::new() } else { format!(" · {when}") },
                           if !x.ok { format!("\n   ⚠️ {}", esc(&x.error)) } else { String::new() }));
        }
    }
    let won = |v: f64| match krw { Some(k) if k != 0.0 => format!(" ≈ {}원", fc(v * k, 0, false)), _ => String::new() };
    l.push(String::new());
    l.push("━━━━━━━━━━━━━━".into());
    l.push(format!("지갑 합계 <b>{} USDT</b>{}{}", n2(total), won(total),
                   if mt5_total > 0.0 { format!("\n   = MT5 평가금의 <b>{:.1}%</b>", total / mt5_total * 100.0) } else { String::new() }));
    if !mt5.is_empty() {
        l.push(format!("MT5 평가금 <b>{}</b>{}", n2(mt5_total), won(mt5_total)));
    }
    if !banks.is_empty() {
        l.push(format!("은행 <b>{}원</b>", fc(bank_krw, 0, false)));
    }
    if !mt5.is_empty() || !banks.is_empty() {
        let parts: Vec<&str> = [("지갑", true), ("MT5", !mt5.is_empty()), ("은행", !banks.is_empty())].into_iter().filter(|x| x.1).map(|x| x.0).collect();
        let gk = match krw { Some(k) if k != 0.0 => Some((total + mt5_total) * k + bank_krw), _ => None };
        l.push(format!("전체 ({}) <b>{}</b>{}", parts.join(" + "), n2(grand), match gk { Some(g) if g != 0.0 => format!(" ≈ <b>{}원</b>", fc(g, 0, false)), _ => String::new() }));
    }
    if let Some(k) = krw.filter(|k| *k != 0.0) {
        l.push(format!("<i>1 USDT = {}원 · MT5 계좌 달러는 USDT 와 1:1 로 계산</i>", fc(k, 0, false)));
    }
    if !bn.deps.is_empty() {
        l.push(String::new());
        l.push("최근 바이낸스 입금".into());
        for (t, coin, net, a) in bn.deps.iter().take(3) {
            l.push(format!("   {}  +{} ({net})", mdhm_kst(*t), amt(coin, *a)));
        }
    }
    if ws.is_empty() {
        l.push("\n<i>개인 지갑 추가: /잔고 추가 네트워크 주소 이름 (예: /잔고 추가 tron T… 지갑1)</i>".into());
    }
    Some(crate::rp::cut(&l.join("\n")))
}


// ── /잔고 추가 · 삭제 · 알림 · 은행 (wallets.cmd 의 설정 바꾸기) ──

enum Sub {
    Py,
    Say(String),        // 이 글만 (Python 의 ValueError · 알림 켜고 끄기)
    SayView(String),    // 이 글 + 잔고 화면
}

const NET_KEYS: [&str; 10] = ["bsc", "eth", "polygon", "arbitrum", "base", "optimism", "avax", "tron", "sol", "btc"];

fn guess_net(a: &str) -> &'static str {
    for k in ["tron", "btc", "sol"] {
        if valid_addr(k, a) {
            return k;
        }
    }
    if valid_addr("bsc", a) { "bsc" } else { "" }
}

fn nets_line() -> String {
    NET_KEYS.join(" · ")
}

fn save_wallets(data: &Path, raw: &Value, lst: Option<&[(String, String, String)]>, notify: Option<bool>) -> Result<(), Result<String, ()>> {
    let mut cur = match raw { Value::Object(m) => m.clone(), _ => Map::new() };
    if let Some(lst) = lst {
        let mut clean: Vec<Value> = vec![];
        let mut seen: Vec<(String, String)> = vec![];
        for (n, a, lb) in lst {
            let a = a.trim().to_string();
            let mut net = net_key(n);
            if net.is_empty() {
                net = guess_net(&a);
            }
            if net.is_empty() {
                return Err(Ok(format!("네트워크를 고르세요: {}", a.chars().take(20).collect::<String>())));
            }
            if !valid_addr(net, &a) {
                return Err(Ok(format!("{} 주소가 아닙니다: {}…", net_name(net), a.chars().take(24).collect::<String>())));
            }
            let key = (net.to_string(), a.to_lowercase());
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            clean.push(json!({"network": net, "address": a, "label": lb.trim().chars().take(30).collect::<String>()}));
        }
        cur.insert("list".into(), Value::Array(clean));
        cur.shift_remove("bsc");
    }
    if let Some(on) = notify {
        cur.insert("notify".into(), json!(on));
    }
    match crate::settings::update(data, &json!({"wallets": cur}), false, None) {
        Ok(_) => Ok(()),
        Err(_) => Err(Err(())),
    }
}

fn sub_cmd(data: &Path, w: &[&str]) -> Sub {
    let st = settings(data);
    let raw = match st.get("wallets") { Some(v @ Value::Object(_)) => v.clone(), None | Some(Value::Null) => json!({}), Some(v) if !truthy(Some(v)) => json!({}), _ => return Sub::Py };
    let cur: Vec<(String, String, String)> = list(&raw).into_iter().map(|x| (x.net.to_string(), x.addr, x.label)).collect();
    let esc_all = |t: String| Sub::Say(esc(&t));
    match w[0] {
        "추가" | "add" => {
            if w.len() < 2 {
                return esc_all(format!("예) /잔고 추가 tron T… 지갑1 · /잔고 추가 eth 0x… 메타마스크\n네트워크: {}", nets_line()));
            }
            let n0 = net_key(w[1]);
            let (addr, rest) = if !n0.is_empty() && w.len() > 2 { (w[2], &w[3..]) } else { (w[1], &w[2..]) };
            let net = if n0.is_empty() { guess_net(addr) } else { n0 };
            if net.is_empty() {
                return esc_all(format!("주소 모양을 모르겠습니다. 네트워크를 앞에 붙여 주세요. 예) /잔고 추가 sol 주소\n네트워크: {}", nets_line()));
            }
            let mut lst = cur.clone();
            let label = if rest.is_empty() { format!("지갑{}", cur.len() + 1) } else { rest.join(" ") };
            lst.push((net.to_string(), addr.to_string(), label));
            match save_wallets(data, &raw, Some(&lst), None) {
                Ok(()) => Sub::SayView(format!("➕ {} 지갑 추가: {}", net_name(net), esc(&short(addr)))),
                Err(Ok(m)) => esc_all(m),
                Err(Err(())) => Sub::Py,
            }
        }
        "삭제" | "del" | "remove" => {
            let i: i64 = match w.get(1) {
                Some(x) if !x.is_empty() && x.chars().all(|c| c.is_ascii_digit()) => match x.parse::<i64>() { Ok(v) => v - 1, Err(_) => return Sub::Py },
                Some(x) if x.chars().any(|c| c.is_numeric()) && x.chars().all(|c| c.is_numeric()) => return Sub::Py,   // 유니코드 숫자 - Python int() 오류
                _ => -1,
            };
            if !(0..cur.len() as i64).contains(&i) {
                let l: Vec<String> = cur.iter().enumerate().map(|(n, x)| format!("{}. {} {} {}", n + 1, net_name(net_key(&x.0)), esc(&x.2), short(&x.1))).collect();
                return esc_all(format!("지울 번호를 붙여 주세요. 예) /잔고 삭제 1\n{}", if l.is_empty() { "(없음)".to_string() } else { l.join("\n") }));
            }
            let mut lst = cur.clone();
            let gone = lst.remove(i as usize);
            match save_wallets(data, &raw, Some(&lst), None) {
                Ok(()) => Sub::SayView(format!("🗑 지갑 삭제: {} {} {}", net_name(net_key(&gone.0)), esc(&gone.2), short(&gone.1))),
                Err(Ok(m)) => esc_all(m),
                Err(Err(())) => Sub::Py,
            }
        }
        "알림" | "notify" => {
            let on = !(w.len() > 1 && ["끄기", "off"].contains(&w[1]));
            match save_wallets(data, &raw, None, Some(on)) {
                Ok(()) => Sub::Say(format!("입금 알림 {} (바이낸스 입금 · 개인 지갑 잔고 늘어남, 5분마다 확인)", if on { "켬" } else { "끔" })),
                Err(_) => Sub::Py,
            }
        }
        _ => bank_cmd(data, &st, w),
    }
}

/// /잔고 은행 이름 금액 · /잔고 은행 이름 삭제 (banks.set_manual)
fn bank_cmd(data: &Path, st: &Value, w: &[&str]) -> Sub {
    let mut braw = match st.get("banks") { None | Some(Value::Null) => Map::new(), Some(v) if !truthy(Some(v)) => Map::new(), Some(Value::Object(m)) => m.clone(), _ => return Sub::Py };
    if !truthy(braw.get("hook_token")) {
        // banks.cfg() 가 hook_token 을 만들어 저장 (src/codef.rs cfg 와 같음)
        if data.join("rust_codef.off").exists() || crate::codef::cfg(data).is_none() {
            return Sub::Py;
        }
        let st2 = settings(data);
        braw = match st2.get("banks") { Some(Value::Object(m)) => m.clone(), _ => return Sub::Py };
        if !truthy(braw.get("hook_token")) {
            return Sub::Py;
        }
    }
    let raw_manual: Vec<Value> = match braw.get("manual") { None | Some(Value::Null) => vec![], Some(v) if !truthy(Some(v)) => vec![], Some(Value::Array(a)) => a.clone(), _ => return Sub::Py };
    // cfg()["manual"]
    let mut manual: Vec<(String, f64, Value, String)> = vec![];
    for m in &raw_manual {
        let Value::Object(m) = m else { return Sub::Py };
        let name = match m.get("name") { None => String::new(), Some(Value::String(s)) => s.clone(), Some(_) => return Sub::Py };
        let amount = match m.get("amount") { Some(v) if truthy(Some(v)) => match v.as_f64() { Some(x) if v.is_number() => x, _ => return Sub::Py }, _ => 0.0 };
        let via = match m.get("via") { Some(Value::String(s)) => s.clone(), Some(v) if !truthy(Some(v)) => String::new(), None => String::new(), Some(_) => return Sub::Py };
        manual.push((name, amount, m.get("at").cloned().unwrap_or(Value::Null), via));
    }
    if w.len() < 3 {
        let l: Vec<String> = manual.iter().map(|m| format!("{}  {}원", m.0, fc(m.1, 0, false))).collect();
        return Sub::Say(esc(&format!("예) /잔고 은행 토스 1234000 · /잔고 은행 토스 삭제\n직접 입력한 은행:\n{}", if l.is_empty() { "(없음)".to_string() } else { l.join("\n") })));
    }
    let (name, val) = (w[1], w[2]);
    // items = (이름, 금액, via, touch)
    let (items, msg): (Vec<(String, f64, String, bool)>, String) = if val == "삭제" || val == "del" {
        (manual.iter().filter(|m| m.0 != name).map(|m| (m.0.clone(), m.1, m.3.clone(), false)).collect(), format!("🗑 {} 지웠습니다", esc(name)))
    } else {
        let t = val.replace(',', "").replace('원', "");
        let amt = match crate::pyfmt::float(&json!(t)) {
            Some(Ok(x)) if x.is_finite() && t.is_ascii() => x,
            Some(Err(())) if t.is_ascii() => return Sub::Say(esc("금액은 숫자로. 예) /잔고 은행 토스 1234000")),
            _ => return Sub::Py,
        };
        let mut it: Vec<(String, f64, String, bool)> = manual.iter().filter(|m| m.0 != name).map(|m| (m.0.clone(), m.1, m.3.clone(), false)).collect();
        it.push((name.to_string(), amt, String::new(), false));
        (it, format!("🏦 {} {}원 저장", esc(name), fc(amt, 0, false)))
    };
    // set_manual
    let mut old: std::collections::HashMap<String, Map<String, Value>> = std::collections::HashMap::new();
    for m in &raw_manual {
        if let Value::Object(m) = m {
            let k = match m.get("name") { Some(Value::String(s)) => s.clone(), _ => continue };
            old.insert(k, m.clone());
        }
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let mut out = vec![];
    for (nm, amt, via, touch) in items {
        let n2: String = nm.trim().chars().take(20).collect();
        if n2.is_empty() {
            continue;
        }
        let prev = old.get(&n2);
        let prev_amt = match prev.and_then(|p| p.get("amount")) { Some(v) if truthy(Some(v)) => match v.as_f64() { Some(x) if v.is_number() => x, _ => return Sub::Py }, _ => 0.0 };
        let same = prev.is_some() && prev_amt == amt;
        let at = if same && !touch { match prev.and_then(|p| p.get("at")) { Some(v) => v.clone(), None => return Sub::Py } } else { json!(now) };
        out.push(json!({"name": n2, "amount": amt, "at": at, "via": via}));
    }
    let mut cur = braw.clone();
    cur.insert("manual".into(), Value::Array(out));
    match crate::settings::update(data, &json!({"banks": cur}), false, None) {
        Ok(_) => Sub::SayView(msg),
        Err(_) => Sub::Py,
    }
}

/// /잔고 (/wallet) - false 면 Python
pub async fn cmd(data: &Path, http: &reqwest::Client, py: &str, tg: &reqwest::Client, base: &str, token: &str, cid: &str, arg: &str) -> bool {
    let w: Vec<&str> = arg.split(crate::tgset::py_space).filter(|x| !x.is_empty()).collect();
    if let Some(f) = w.first() {
        if ["목록", "list"].contains(f) {
            let st = settings(data);
            let raw = match st.get("wallets") { Some(v @ Value::Object(_)) => v.clone(), None | Some(Value::Null) => json!({}), _ => return false };
            let lst = list(&raw);
            let body = lst.iter().enumerate().map(|(n, x)| format!("{}. {} · {}\n<code>{}</code>", n + 1, net_name(x.net), esc(&x.label), x.addr)).collect::<Vec<_>>().join("\n");
            crate::tg::send(tg, base, token, cid, &format!("개인 지갑\n{}", if body.is_empty() { "(없음)".to_string() } else { body }), None).await;
            return true;
        }
        if ["추가", "add", "삭제", "del", "remove", "은행", "bank", "알림", "notify"].contains(f) {
            if data.join("rust_save.off").exists() {
                return false;
            }
            // 설정을 바꾸는 것 (wallets.save_cfg · banks.set_manual) - Rust 가 저장 → 확인 글 → 잔고 화면 (못 만들면 Python /internal/wallet-view)
            return match sub_cmd(data, &w) {
                Sub::Py => false,
                Sub::Say(t) => {
                    crate::tg::send(tg, base, token, cid, &t, None).await;
                    true
                }
                Sub::SayView(t) => {
                    crate::tg::send(tg, base, token, cid, &t, None).await;
                    match view_text(data, http).await {
                        Some(v) => { crate::tg::send(tg, base, token, cid, &format!("{v}\n\n<i>/잔고 추가 네트워크 주소 이름 · /잔고 삭제 번호 · /잔고 목록 · /잔고 은행 토스 1234000 · /잔고 알림 끄기</i>"), None).await; }
                        None if crate::nopy() => { crate::tg::send(tg, base, token, cid, "잔고 조회 실패: 지금은 잔고 화면을 만들지 못했어요. 잠시 뒤 /잔고 로 다시 봐 주세요.", None).await; }
                        None => { let _ = http.post(format!("{py}/internal/wallet-view")).json(&json!({"cid": cid})).timeout(Duration::from_secs(120)).send().await; }
                    }
                    true
                }
            };
        }
    }
    let Some(t) = view_text(data, http).await else {
        if crate::nopy() {
            crate::tg::send(tg, base, token, cid, "잔고 조회 실패: 지금은 잔고 화면을 만들지 못했어요. 잠시 뒤 /잔고 로 다시 봐 주세요.", None).await;
            return true;
        }
        return false;
    };
    crate::tg::send(tg, base, token, cid, &format!("{t}\n\n<i>/잔고 추가 네트워크 주소 이름 · /잔고 삭제 번호 · /잔고 목록 · /잔고 은행 토스 1234000 · /잔고 알림 끄기</i>"), None).await;
    true
}

// ── 🛠 관리 화면 지갑 탭 (api/admin_router.py wallets_put · services/wallets.py cfg · save_binance · save_cfg · banks.set_manual) ──

/// wallets.cfg() - 화면용 (Secret 은 안 보냄)
pub(crate) fn admin_cfg(data: &Path) -> Option<Value> {
    let st = settings(data);
    let raw = match st.get("wallets") { Some(v @ Value::Object(_)) => v.clone(), None | Some(Value::Null) => json!({}), Some(v) if !truthy(Some(v)) => json!({}), _ => return None };
    let lst: Vec<Value> = list(&raw).into_iter().map(|w| json!({"network": w.net, "address": w.addr, "label": w.label})).collect();
    let (mut k, mut src) = (String::new(), "");
    if let Some(enc) = raw.get("binance_enc").filter(|v| truthy(Some(v))) {
        let enc = enc.as_str()?;
        if let Some(d) = fernet_decrypt(data, enc).and_then(|s| serde_json::from_str::<Value>(&s).ok()) {
            if truthy(d.get("key")) && truthy(d.get("secret")) {
                k = d["key"].as_str()?.to_string();
                src = "admin";
            }
        }
    }
    if src.is_empty() {
        let root = data.parent().unwrap_or(data);
        let (ek, es) = (env_or_dotenv(root, "BINANCE_API_KEY"), env_or_dotenv(root, "BINANCE_API_SECRET"));
        if !ek.is_empty() && !es.is_empty() {
            k = ek;
            src = "env";
        }
    }
    let masked = if k.is_empty() { String::new() } else {
        let c: Vec<char> = k.chars().collect();
        format!("{}…{}", c.iter().take(4).collect::<String>(), c[c.len().saturating_sub(4)..].iter().collect::<String>())
    };
    let nets: Map<String, Value> = NET_KEYS.iter().map(|n| (n.to_string(), json!(net_name(n)))).collect();
    Some(json!({"list": lst, "notify": truthy(Some(raw.get("notify").unwrap_or(&json!(true)))), "binance": !k.is_empty(), "binance_src": src,
                "binance_key": masked, "networks": nets}))
}

fn sect_of(st: &Value, k: &str) -> Option<Map<String, Value>> {
    match st.get(k) { None | Some(Value::Null) => Some(Map::new()), Some(Value::Object(m)) => Some(m.clone()), Some(v) if !truthy(Some(v)) => Some(Map::new()), _ => None }
}

fn key_ok(s: &str) -> bool {
    (20..=128).contains(&s.len()) && s.chars().all(|c| c.is_ascii_alphanumeric())
}

/// PUT /api/wallets (CODEF 키는 Python - 은행 연결 상태가 Python 메모리에 있음). None = Python 에게 (아무것도 안 바꿈)
pub(crate) fn admin_put(data: &Path, b: &Map<String, Value>) -> Option<Value> {
    // CODEF 키 (banks.clear_codef · set_codef_keys) - 빈 칸 오류(400)는 Python 에게 (아무것도 안 바꾼 채로)
    let codef: Option<Option<(String, String, String)>> = if data.join("rust_codef.off").exists() && ["codef_clear", "codef_keys"].iter().any(|k| truthy(b.get(*k))) {
        return None;
    } else if truthy(b.get("codef_clear")) {
        Some(None)
    } else if let Some(k) = b.get("codef_keys").filter(|v| truthy(Some(v))) {
        let g = |n: &str| -> Option<String> { match k.get(n) { Some(Value::String(x)) => Some(x.clone()), None | Some(Value::Null) => Some(String::new()), _ => None } };
        let (a, s2, c) = (g("client_id")?, g("client_secret")?, g("public_key")?);
        if !k.is_object() || a.trim_matches(crate::tgset::py_space).is_empty() || s2.trim_matches(crate::tgset::py_space).is_empty() || c.split(crate::tgset::py_space).all(|x| x.is_empty()) {
            return None;
        }
        Some(Some((a, s2, c)))
    } else { None };
    let pys = |v: Option<&Value>| -> Option<String> { match v { Some(x) if truthy(Some(x)) => x.as_str().map(|s| s.trim_matches(crate::tgset::py_space).to_string()), _ => Some(String::new()) } };
    // ── 먼저 전부 확인 (하나라도 틀리면 Python 이 처음부터) ──
    let bin = if truthy(b.get("binance_clear")) { Some(None) } else if truthy(b.get("binance_key")) || truthy(b.get("binance_secret")) {
        let (k, s) = (pys(b.get("binance_key"))?, pys(b.get("binance_secret"))?);
        if !key_ok(&k) || !key_ok(&s) {
            return None;
        }
        Some(Some(fernet_encrypt(data, &serde_json::to_string(&json!({"key": k, "secret": s})).ok()?.replace("\",\"", "\", \"").replace("\":\"", "\": \""))?))
    } else { None };
    let st = settings(data);
    let manual: Option<Vec<Value>> = match b.get("manual_banks") {
        None | Some(Value::Null) => None,
        Some(Value::Array(items)) => {
            let braw = sect_of(&st, "banks")?;
            let old: Vec<(Value, Value)> = match braw.get("manual") { Some(Value::Array(a)) => a.iter().map(|m| m.as_object().map(|o| (o.get("name").cloned().unwrap_or(Value::Null), m.clone()))).collect::<Option<_>>()?, Some(v) if truthy(Some(v)) => return None, _ => vec![] };
            let now = (now_ms() / 1000) as i64;
            let mut out = vec![];
            for m in items {
                let Value::Object(m) = m else { return None };
                let name: String = pys(m.get("name"))?.chars().take(20).collect();
                if name.is_empty() {
                    continue;
                }
                let a = m.get("amount").cloned().unwrap_or(Value::Null);
                let txt = match &a { Value::String(x) => x.clone(), Value::Number(_) => crate::settings::py_str(&a), _ => return None };
                let amt = crate::pyfmt::float(&json!(txt.replace(',', "")))?.ok()?;
                if !amt.is_finite() {
                    return None;
                }
                let prev = old.iter().rev().find(|(n, _)| n == &json!(name)).map(|x| x.1.clone());
                let same = match prev.as_ref().filter(|p| truthy(Some(p))) { Some(p) => { let pa = p.get("amount").filter(|v| truthy(Some(v))).cloned().unwrap_or(json!(0)); crate::pyfmt::float(&pa)?.ok()? == amt } None => false };
                let at = if same && !truthy(m.get("touch")) { prev.as_ref()?.get("at")?.clone() } else { json!(now) };
                let via = if m.contains_key("via") { m["via"].clone() } else { prev.as_ref().and_then(|p| p.get("via").cloned()).unwrap_or(json!("")) };
                out.push(json!({"name": name, "amount": amt, "at": at, "via": via}));
            }
            Some(out)
        }
        _ => return None,
    };
    let lst: Option<Vec<Value>> = match b.get("list") {
        None | Some(Value::Null) => None,
        Some(Value::Array(items)) => {
            let mut clean = vec![];
            let mut seen: Vec<(String, String)> = vec![];
            for w in items {
                let Value::Object(w) = w else { return None };
                let n = match w.get("network") { Some(x) if truthy(Some(x)) => x.as_str()?.to_string(), _ => String::new() };
                let a = match w.get("address") { Some(x) if truthy(Some(x)) => match x { Value::String(s) => s.clone(), Value::Array(_) | Value::Object(_) => return None, _ => crate::settings::py_str(x) }, _ => String::new() };
                let a = a.trim_matches(crate::tgset::py_space).to_string();
                let mut net = net_key(&n);
                if net.is_empty() {
                    net = guess_net(&a);
                }
                if net.is_empty() || !valid_addr(net, &a) {
                    return None;
                }
                let key = (net.to_string(), a.to_lowercase());
                if seen.contains(&key) {
                    continue;
                }
                seen.push(key);
                let lb = match w.get("label") { Some(x) if truthy(Some(x)) => match x { Value::String(s) => s.clone(), Value::Array(_) | Value::Object(_) => return None, _ => crate::settings::py_str(x) }, _ => String::new() };
                clean.push(json!({"network": net, "address": a, "label": lb.trim_matches(crate::tgset::py_space).chars().take(30).collect::<String>()}));
            }
            Some(clean)
        }
        _ => return None,
    };
    // ── 저장 (Python 과 같은 순서 · 같은 덩어리) ──
    if let Some(bv) = bin {
        let mut cur = sect_of(&settings(data), "wallets")?;
        match bv {
            None => { cur.insert("binance_enc".into(), json!("")); }   // 빈 값 = 지움 (services/wallets.py save_binance 와 같게)
            Some(e) => { cur.insert("binance_enc".into(), json!(e)); }
        }
        crate::settings::update(data, &json!({"wallets": cur}), false, None).ok()?;
    }
    match codef {
        Some(None) => crate::codef::clear(data)?,
        Some(Some((a, s2, c))) => crate::codef::set_keys(data, &a, &s2, &c).ok()?,
        None => {}
    }
    if let Some(out) = manual {
        let mut cur = sect_of(&settings(data), "banks")?;
        cur.insert("manual".into(), Value::Array(out));
        crate::settings::update(data, &json!({"banks": cur}), false, None).ok()?;
    }
    let mut cur = sect_of(&settings(data), "wallets")?;
    if let Some(c) = lst {
        cur.insert("list".into(), Value::Array(c));
        cur.shift_remove("bsc");
    }
    if let Some(n) = b.get("notify").filter(|v| !v.is_null()) {
        cur.insert("notify".into(), json!(truthy(Some(n))));
    }
    crate::settings::update(data, &json!({"wallets": cur}), false, None).ok()?;
    cache_clear();
    admin_cfg(data)
}


// ── 🛠 관리 화면 지갑 탭 GET /api/wallets 의 data (services/wallets.py summary - 같은 JSON 모양) ──
static SUM_CACHE: std::sync::Mutex<Option<(f64, Value)>> = std::sync::Mutex::new(None);

/// 잔고 캐시 비움 (wallets._cache.clear() 와 같은 때)
pub(crate) fn cache_clear() {
    *SUM_CACHE.lock().unwrap() = None;
}

/// Python sum - 실수가 하나라도 있으면 실수 (3.12 보정 합) · 아니면 정수
fn psum(xs: &[(f64, bool)]) -> (f64, bool) {
    (fsum(xs.iter().map(|x| x.0)), xs.iter().any(|x| x.1))
}

fn pnum(x: (f64, bool)) -> Value {
    if x.1 { json!(x.0) } else { json!(x.0 as i64) }
}

fn asset_json(a: &Asset, wh: bool) -> Value {
    let mut m = Map::new();
    m.insert("asset".into(), json!(a.asset));
    m.insert("amount".into(), json!(a.amount));
    if wh {
        m.insert("where".into(), json!(a.wh));
    }
    m.insert("usdt".into(), match a.usdt { Some(v) => json!(v), None => Value::Null });
    Value::Object(m)
}

/// 자산 usdt 합 - (usdt or 0)
fn usdt_sum(assets: &[Asset]) -> (f64, bool) {
    psum(&assets.iter().map(|x| match x.usdt { Some(v) => (v, true), None => (0.0, false) }).collect::<Vec<_>>())
}

/// None = Python 에게 (지갑 오류 글 · 모양이 이상한 응답 등)
pub(crate) async fn admin_summary(data: &Path, http: &reqwest::Client, refresh: bool) -> Option<Value> {
    if !refresh {
        if let Some((at, v)) = SUM_CACHE.lock().unwrap().clone() {
            if at > now_f() - 60.0 {
                return Some(v);
            }
        }
    }
    let st = settings(data);
    let raw = match st.get("wallets") { Some(v @ Value::Object(_)) => v.clone(), None | Some(Value::Null) => json!({}), Some(v) if !truthy(Some(v)) => json!({}), _ => return None };
    crate::codef::raw(data)?;
    let lst = list(&raw);
    let notify = truthy(Some(raw.get("notify").unwrap_or(&json!(true))));
    let px = prices(http).await;
    let wal_f = join_all(lst.iter().map(|w| balances(http, w)).collect());
    let (bn, krw, mt5, wres) = tokio::join!(binance_view(data, http, &raw, &px), krw_rate(http), mt5_list(data, http), wal_f);
    let bn = bn?;
    let mt5 = mt5?;
    let mut ws = vec![];
    let mut wtot = vec![];
    for (w, r) in lst.iter().zip(wres) {
        let vals = r.ok()?;                           // 지갑 오류 글은 Python 과 다름 → Python
        let mut assets = vec![];
        for (a, v) in vals {
            if v > if stable(&a) { 0.005 } else { 1e-8 } {
                assets.push(Asset { usdt: usdt_of(&a, v, &px), asset: a, amount: v, wh: vec![] });
            }
        }
        let t = usdt_sum(&assets);
        wtot.push(t);
        let label = if w.label.is_empty() { short(&w.addr) } else { w.label.clone() };
        ws.push(json!({"network": w.net, "network_name": net_name(w.net), "address": w.addr, "label": label, "ok": true, "error": "",
                       "assets": assets.iter().map(|a| asset_json(a, false)).collect::<Vec<_>>(), "total_usdt": pnum(t)}));
    }
    let bn_total = if bn.ok { usdt_sum(&bn.assets) } else { (0.0, true) };
    let bn_json = json!({"configured": bn.configured, "ok": bn.ok, "error": bn.error, "assets": bn.assets.iter().map(|a| asset_json(a, true)).collect::<Vec<_>>(),
                         "total_usdt": pnum(bn_total), "deposits": bn.deps_json});
    let mt5_json: Vec<Value> = mt5.iter().map(|m| if m.ok {
        json!({"account_number": m.num, "ok": true, "equity": m.equity, "balance": m.bal, "margin": m.margin, "currency": m.cur})
    } else {
        json!({"account_number": m.num, "ok": false, "equity": 0.0, "currency": ""})
    }).collect();
    // 은행 (원화) - 맨 끝에 (CODEF 를 부르면 banks_state.json 을 씀)
    let bk = crate::codef::summary(data, http, refresh).await?;
    // 합계 (Python 과 같은 순서 · 같은 정수/실수)
    let first = if bn.ok { bn_total } else { (0.0, false) };
    let ws_sum = psum(&wtot);
    let total = (first.0 + ws_sum.0, first.1 || ws_sum.1);
    let mt5_total = psum(&mt5.iter().filter(|m| m.ok).map(|m| (m.equity, true)).collect::<Vec<_>>());
    let bank_krw = (bk["total_krw"].as_f64()?, bk["total_krw"].is_f64());
    let k = krw.filter(|k| *k != 0.0);
    let bank_usdt = match k { Some(k) => bank_krw.0 / k, None => 0.0 };
    let grand = total.0 + mt5_total.0 + bank_usdt;
    let out = json!({
        "binance": bn_json, "wallets": ws, "mt5": mt5_json, "banks": bk["banks"], "total_usdt": pnum(total), "mt5_total": pnum(mt5_total),
        "bank_krw": pnum(bank_krw), "bank_usdt": bank_usdt,
        "wallet_pct": if mt5_total.0 > 0.0 { json!(total.0 / mt5_total.0 * 100.0) } else { Value::Null },
        "grand_usdt": grand, "krw_rate": match krw { Some(x) => json!(x), None => Value::Null },
        "total_krw": match k { Some(k) => json!(total.0 * k), None => Value::Null },
        "grand_krw": match k { Some(k) => json!((total.0 + mt5_total.0) * k + bank_krw.0), None => Value::Null },
        "notify": notify, "at": now_f() as i64,
    });
    *SUM_CACHE.lock().unwrap() = Some((now_f(), out.clone()));
    Some(out)
}
