//! 버전 번호는 VERSION 파일에서 (Cargo.toml 의 version 은 0.88.0 으로 고정)
//!   Cargo.toml version 을 바꾸면 Rust 가 지난 빌드 결과를 버리고 서버 코드를 처음부터 다시 빌드함 (서버 PC 8분)
//!   VERSION 파일만 바꾸면 바뀐 부분만 다시 빌드 → 코드에서는 env!("TRADEROS_VER")
fn main() {
    println!("cargo:rerun-if-changed=VERSION");
    let v = std::fs::read_to_string("VERSION").expect("rust/server/VERSION 파일이 없음");
    let v = v.trim();
    assert!(!v.is_empty() && v.chars().all(|c| c.is_ascii_digit() || c == '.'), "VERSION 파일 내용이 이상함: {v:?}");
    println!("cargo:rustc-env=TRADEROS_VER={v}");
}
