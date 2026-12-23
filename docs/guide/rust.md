# 🦀 Rust 로 조금씩 옮기기

Python 서버(FastAPI)는 그대로 두고, 작은 부분부터 Rust 가 넘겨받습니다. 망가져도 바로 Python 으로 돌아가게 만듭니다.

| 무엇 | 어디 | 하는 일 | 없거나 실패하면 |
|---|---|---|---|
| 웹 복리 계산 | `rust/compound` → `web_ui/compound.wasm` | 💹 복리 계산 (브라우저에서) | JS 로 계산 |
| 계산 모듈 `traderos_rs` | `rust/native` → `native/traderos_rs.pyd` | 원웨이 다리 찾기 (처음에 Python 결과와 비교) | Python 으로 계산 |
| Rust 서버 `traderos_server` | `rust/server` → `native/traderos_server.exe` | 127.0.0.1:8200 · 웹 `/rs/…` (FastAPI 가 넘겨줌) · 백테스트 결과 · 근거 태그 목록 · 근거별 거래 수 (DB 읽기 전용) · 포지션 탭의 지금 포지션 (MT5 워커에게 물음) · 근거 이름 바꾸기 (DB 쓰기) · ↩️ 1시간봉 되돌림 알림 (20초마다 스스로) | 웹이 Python 주소로 다시 부름 · 알림은 Python 이 보냄 |

- 빌드: 릴리스 때 GitHub Actions (`.github/workflows/release.yml`) - 실패해도 릴리스는 그대로
- 상태: 텔레그램 `/update` (최신 버전일 때 아래에 Rust 서버 · 계산 모듈) · `/원웨이` 맨 아래 · 웹 백테스트 '🦀 Rust 서버에서 받음' · 복리 '🦀 Rust (웹어셈블리)로 계산'
- 🔒 `/internal/notify` 는 이 PC 안에서 직접 온 요청만 받음 (밖에서는 로그인해도 403)
- Rust 서버 기록: `logs/rust_server.log` · 서버가 켜질 때 같이 켜지고, 죽으면 1분 안에 다시 켜지고, 서버가 꺼질 때 같이 꺼짐

## 다음 단계 (천천히)

1. ✅ 작은 Rust 서버 · 백테스트 결과
2. ✅ DB 읽기 - 근거 태그 목록 · 근거별 거래 수 (rusqlite 로 SQLite 를 읽기 전용으로) · 웹 근거 관리 아래 '🦀 Rust 서버가 DB에서 읽음'
3. ✅ MT5 워커에게 묻기 - 포지션 탭의 지금 포지션 (계좌번호 → DB 에서 계좌 id → 워커 127.0.0.1:9000+id) · 갱신 시각 옆 🦀 · Rust 가 꺼져 있으면 1분 동안 바로 Python
4. ✅ 첫 쓰기 - 웹 근거 관리의 근거 이름 바꾸기 (트랜잭션 하나 · Python 과 같은 규칙 · '이름을 바꿨어요 (🦀 Rust 서버가 저장)')
5. ✅ 스스로 도는 일 - ↩️ 1시간봉 되돌림 알림 (Rust 가 20초마다 계산 → Python `/internal/notify` 로 부탁 · 중요도 · 알림방은 Python 규칙 그대로) · Rust 가 맡는 동안 Python 은 계산만 하고 안 보냄 (두 번 안 감) · Rust 가 꺼지면 Python 이 바로 이어서 보냄 · `/update` 에 '되돌림 알림은 Rust 가 보냄'
6. 마지막 - 주문 · 잠금 · 손절 (충분히 검증한 뒤)
