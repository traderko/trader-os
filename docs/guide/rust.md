# 🦀 Rust 로 조금씩 옮기기

Python 서버(FastAPI)는 그대로 두고, 작은 부분부터 Rust 가 넘겨받습니다. 망가져도 바로 Python 으로 돌아가게 만듭니다.

| 무엇 | 어디 | 하는 일 | 없거나 실패하면 |
|---|---|---|---|
| 웹 복리 계산 | `rust/compound` → `web_ui/compound.wasm` | 💹 복리 계산 (브라우저에서) | JS 로 계산 |
| 계산 모듈 `traderos_rs` | `rust/native` → `native/traderos_rs.pyd` | 원웨이 다리 찾기 (처음에 Python 결과와 비교) | Python 으로 계산 |
| Rust 서버 `traderos_server` | `rust/server` → `native/traderos_server.exe` | 127.0.0.1:8200 · 웹 `/rs/…` (FastAPI 가 넘겨줌) · 백테스트 결과 · 근거 태그 목록 · 근거별 거래 수 (DB 읽기 전용) · 포지션 탭의 지금 포지션 (MT5 워커에게 물음) · 근거 이름 바꾸기 (DB 쓰기) · ↩️ 1시간봉 되돌림 알림 (20초마다 스스로) · 🔒 잠금 판단 (그림자 - 맞춰 보기만) | 웹이 Python 주소로 다시 부름 · 알림은 Python 이 보냄 |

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
6. 🔒 잠금 판단 - ✅ **Rust 먼저 · Python 보조** (v0.18.230): EA 의 `/lock/status` 를 Rust 가 판단 (`/rs/lock/state` · `rust/server/src/lock.rs`)
   - Rust 가 실패(꺼짐 · 1초 안에 답 없음 · 오류 · DB 값 못 읽음 · 설정 이상)하면 Python 이 판단 - '잠금 없음'으로 넘어가지 않음
   - 계좌마다 30초에 한 번은 Python 도 판단해 맞춰 봄 → 한 번이라도 다르면 그 뒤로 Python 만 씀 (서버를 다시 켤 때까지) + 텔레그램 알림 + `logs/rust_shadow.log`
   - 일일 손실 · 수동 잠금 종류는 Python 이 붙임 · API 키 검사 · EA 연결 표시도 Python
   - 주문 · 청산 · 손절 걸기는 MT5 라이브러리가 Python 에만 있어서 Python 워커가 그대로 함

## Rust 먼저 · Python 보조 (v0.18.230 ~)

- Rust 서버가 `/rs/health` 의 `routes` 로 '내가 받는 주소' 를 알려 주면, Python(main.py `_RustFirst`)이 그 주소는 Rust 에게 먼저 넘김
- Rust 가 성공(2xx)하면 그 답 그대로 (머리 `x-served-by: rust`), 그 밖(꺼짐 · 시간 초과 · 오류 · 4xx)은 Python 이 원래대로 답함
- 로그인 검사는 Python 이 먼저 · 웹 · 앱 주소는 그대로
- 지금 Rust 가 먼저 받는 주소: 백테스트 목록 · 결과, 근거 태그 목록 · 근거별 거래 수, 지금 포지션, 근거 이름 바꾸기, 📒 그 달 거래 목록(`/trades` - v0.18.231) · 연간 거래 · 청산 직전 잔고(모두 저장돼 있을 때 - 빈 게 있으면 Python 이 채움) · 📈 실시간 차트 설정 · 추세선 (v0.18.232) · 📘 노트 읽기 · 📦 묶음 거래 (v0.18.233) · 🔒 일일 손실 기록 · 📋 근거 복사할 거래 목록 (v0.18.234) · ✏️ 저장: 실시간 차트 설정 · 추세선 · 노트 (v0.18.235 - 두 번 저장해도 같은 결과인 것만) · 🗄 DB 저장: 거래 근거 통째로 바꾸기 · 거래 메모 고치기 (v0.18.236 - 새 메모 만들기는 Python) + 잠금 판단
- nginx 는 그대로 (nginx → Python :8000 → 필요한 것만 Rust :8200). Rust 가 맨 앞(:8000)에 서는 건 거의 다 옮긴 마지막에 - 그때 nginx 에 Python 을 예비(backup)로 붙임
- 하나씩 더 옮길 때마다 Rust 에 주소를 더하면 Python 보조가 저절로 붙음 · `/update` 에 'Rust 가 N번 답함 · Python 이 M번 대신 답함'

## 🌒 그림자 비교 (v0.18.237 ~) - 먼저 만들고 실제 요청으로 검증

- Rust 서버 `/rs/health` 의 `shadow` 주소는 **Python 이 답하고**, 같은 요청을 Rust 도 받아 두 답을 맞춰 봄 (주소마다 3초에 한 번)
- 사용자에게는 늘 Python 답 → Rust 가 틀려도 아무 영향 없음
- 다르면 `logs/rust_shadow_routes.log` · `/update` 에 '그림자 비교: 같음 N · 다름 M'
- 며칠 동안 다름 0 인 주소만 Rust 먼저(routes)로 옮김
- 저장하는 주소는 두 번 저장되면 안 돼서 그림자로 못 돌림 - DB 복사본으로 따로 비교
- 지금 그림자: 거래 하나 · 기본 계좌 · 백테스트 근거 · 확인 문구 목록 · 가이드 목차 · 가이드 문서 · 기부 기록 · 월말 잔고 · 그 달 입출금 (v0.18.238) · 📅 월간 · 연간 리포트 (v0.18.239 - 워커가 없으면 Python 이 보관본으로)
- MT5 워커에게 그대로 묻는 주소(값이 계속 바뀌어 그림자로 못 맞춰 봄)는 Rust 먼저로 바로: 구간매매 목록 · 봉(/rates) (v0.18.238 - 물어보는 값까지 Python 과 같은지 확인)

## 👀 그림자 → Rust 먼저 (v0.18.248 ~)

- 그림자로 맞춰 보던 11개 주소 (거래 하나 · 기본 계좌 · 백테스트 태그 · 잠금 문구 · 도움말 · 기부 · 잔고 · 월간 · 연간 리포트) 를 **Rust 가 먼저 답함** - 그림자 비교에서 한 번도 다른 적 없음
- 그래도 30초에 한 번은 Python 이 뒤에서 같은 답을 내 맞춰 봄 (답은 이미 Rust 것이 나감 · 기다림 없음)
  - 다르면 둘 다 한 번 더 물어 봄 (그 사이 잔고 등이 바뀌었을 수도) → 그래도 다르면 **그 주소만 Python 으로** (서버를 다시 켤 때까지) + 텔레그램 알림 + `logs/rust_shadow_routes.log`
- `/update` 에 '👀 넘어온 주소 지켜보기 - 같음 · 다름 · 그 사이 바뀜'

## 📈 평가금 1분 기록 (v0.18.249 ~)

- `src/equity.rs` - 계좌마다 10초에 한 번 워커에게 계좌 정보 → 그 분의 마지막 · 최저 · 최고 평가금 · 증거금을 `data/equity.db` 에 (Python `services/equity_log.py` 와 같은 표 · 같은 계산)
  - 지금 분도 10초마다 덮어 써 둠 → Python 은 최신 잔고 · 평가금을 DB 에서 읽음 (/계좌 · 비중 · 매물대 등)
  - 잔고가 바뀌면 입출금 내역을 확인해 flows 에 적고, 새 입금 · 출금은 Python 에게 (`/internal/equity-events` → 출금 알림 · 기부 몫)
  - 출금 실패로 되돌려 받은 돈 빼기도 같은 규칙 (`_drop_failed_withdrawals` 와 500번 맞춰 봄)
- Rust 가 맡으면 Python 은 읽거나 쓰지 않음 · Rust 가 멈추면 Python 이 다시 · 끄려면 `data/rust_equity.off`
- 실시간 현황을 Rust 가 만들 때 읽은 계좌 정보도 기록에 더함 · 포지션은 Python 에게도 넘겨 SL/TP 고친 때 · 종목 이름 기록을 이어 감

## 📈 돌파캔들(BOB) (v0.18.249 ~)

- `src/bob.rs` - 20초마다 보는 종목 × 켠 시간봉의 BOB 방향 갱신 · 새 BOB 알림 (`/internal/push` → 중요도 · 알림방 그대로) · 실시간 현황 BOB 줄 · `/돌파` `/bob` · bo: 버튼
  - 계산 · 글 · 알림을 Python 과 맞춰 봄 (확인 120번 · 알림 40번 · /돌파 40번 모두 같음)
  - 상태 `data/bob_state.json` 은 Rust 가 맡은 동안 Rust 만 씀 (Python 은 읽기만) · Rust 가 멈추면 Python 이 · 끄려면 `data/rust_bob.off`

## 📏 원웨이 장 알림 (다음 배포 ~)

- `src/ow.rs` - 1분마다 종목마다 지금 장의 한 방향 다리 · 단계 넘으면 알림 · 멈춤 알림 · 실시간 현황 '원웨이 진행 중' 줄 · 평소 KTR (지난 20거래일)
- 장 시작 시각 · KTR 은 `src/sess.rs` (grid.py · market_time.py 와 같음 - 서머타임 앞뒤 포함 3만 번 맞춰 봄)
- 알림 · 상태 파일 · 줄을 Python 과 맞춰 봄 (확인 24번 · 알림 39번 모두 같음)
- 알림 차트 그림은 아직 Python (`oneway.chart_png` - Rust 가 봉 · 다리를 `/internal/push` 로 넘김)
- `/원웨이` 명령 (지금 상태 · 지난 날짜 · 설정 바꾸기) 은 아직 Python · 끄려면 `data/rust_oneway.off`

## 💸 출금 알림 (다음 배포 ~)

- `src/withdraw.rs` - 장 바뀌기 전 출금 가능 알림 · 출금 확인 알림 · 큰 수익 알림 + 출금 가능액 계산 (`get_withdraw_rule` 과 같음 - 재입금 · 출금 실패 · 스톱아웃 포함, 120번 맞춰 봄)
- 보내기는 Python 중요도 규칙 그대로 (`/internal/send-html`) · 상태 `data/withdraw_notice.json` 은 Rust 가 맡은 동안 Rust 만
- 새 입금 알림 · 기부 몫 · `/출금` 명령은 아직 Python · 끄려면 `data/rust_withdraw.off`
- 장 성격 알림은 지금 꺼져 있어(설정 기본) 옮기지 않음 - 켜면 그때 옮기기

## 📥 지갑 입금 알림 (`src/wallets.rs`)

- 5분마다 - 바이낸스 새 입금(완료) · 개인 지갑(BSC · Ethereum · TRON · Polygon · Arbitrum · Base · Optimism · Avalanche · Solana · Bitcoin) 잔고가 늘면 알림 (`/잔고 알림 끄기` 그대로)
- 바이낸스 키: 관리 화면에서 넣은 키(암호화)를 Python 과 같은 암호 키(.env `FERNET_KEY` → `data/secret.key`)로 풀어 메모리에서만 씀 · 입금 내역만 물음 (읽기)
- 상태 `data/wallets_state.json` 은 같은 모양 · `/잔고` 명령 · 은행 조회 · 오래된 은행 잔액 알림은 그대로 Python
- 끄기: `data/rust_wallets.off`

## 🖼 차트 그림 (`src/chart.rs`)

- matplotlib 대신 Rust 가 그림 (tiny-skia + 글꼴 ab_glyph · 맑은 고딕 `C:\Windows\Fonts\malgun.ttf` · `malgunbd.ttf`)
- 📏 원웨이 차트부터 - 같은 내용 · 색 · 큰 글자 · 알림과 함께 사진으로 바로 (설명 1000자 넘으면 글로)
- 글꼴이 없거나 못 그리면 예전처럼 Python 이 그림 · 끄기 `data/rust_chart.off`
- 다음: 체결 차트 · 매매일지 · 복리 · 쌍봉 · 매물대 (하나씩 비교해 보고 옮김)

## 🔔 알림 보내기 (`src/notify.rs`)

- Rust 일(돌파 · 출금 · 지갑 · 되돌림)의 알림을 Python 을 거치지 않고 Rust 가 텔레그램으로 바로 - 중요도 꾸미기 · 알림방 · 긴급 다시 알림 기록은 Python 규칙 그대로
- 🔁 확인 안 된 긴급 알림 다시 보내기도 Rust (`data/urgent/*.json` 같은 모양) · 끄기 `data/rust_urgent.off`
- 앱 푸시(Firebase)가 설정돼 있으면 푸시만 Python 에게 · Python 의 /중요도 목록과 다르면(지문) 예전처럼 Python 이 보냄
- Python 모듈이 보내는 알림은 그 기능을 옮길 때 같이 옮김
- 시험: 보내기 1,300번 · 다시 알림 150번 - Python 과 다름 0

## ⚙️ 설정 저장 (`src/settings.rs`)

- `data/settings.json` 은 Rust 가 저장 - 합치기 · 예전 형식 옮기기 · 확인 규칙(잠금 · 텔레그램 · 지침 · 구간 · 출금 …)을 Python(services/settings_service.py)에서 옮김
- 저장할 때마다 Python 도 똑같이 계산해 함께 보냄 → **같을 때만** Rust 가 저장 · 확인 규칙에 걸리면 같은 말로 거절
  - 다르면 한 번 더 맞춰 보고, 그래도 다르면 서버를 다시 켤 때까지 Python 이 저장 + `logs/rust_settings.log` · `/update` '⚙️ 설정 저장'
  - Rust 가 없거나 애매한 값(밑줄 숫자 등)이면 Python 이 저장 · 끄기: `data/rust_settings.off`
- 기본값은 `src/settings_defaults.json` (Python DEFAULTS 와 같아야 함 - 다르면 위의 맞춰 보기에서 걸림)
- 시험: 무작위 설정 바꾸기 19,000번 - Python 과 다름 0

## ⚖️ /비중 · 📉 /손실률 (`src/tgset.rs`)

- 보기 · 바꾸기를 Rust 가 (저장은 Python - 설정 확인 규칙 그대로) · /비중 잔고는 평가금 기록(equity.db) · /손실률 평가손익은 워커에게 바로
- Rust → Python 부탁(알림 · 저장 · 봇 메시지)은 연결을 다시 쓰지 않음 - Python 이 오류로 답한 뒤 닫은 연결로 다음 부탁이 끊기던 것

## 🚪 정문 (다음 배포 ~)

- EA(`http://127.0.0.1:8000`) · nginx · 웹 · 앱이 닿는 8000 을 Rust 가 받음 (`src/front.rs`) → 지금은 모두 그대로 Python(127.0.0.1:8001)에게 넘김
  - `start.bat`: `native/traderos_server.exe` 가 있으면 Python 을 127.0.0.1:8001 에 (없거나 `data/rust_front.off` 면 예전처럼 Python 이 0.0.0.0:8000)
  - 접속 주소: 이 PC 에서 온 요청은 머리말 그대로 (EA 는 '이 PC', nginx 가 붙인 진짜 주소도 그대로) · 바깥에서 바로 온 요청은 X-Forwarded-For 를 진짜 주소로 덮어씀 → Python 로그인 · 접속 규칙 그대로
  - 다른 주소로 넘기지 않음(리디렉트 그대로) · 쿠키 여러 개 · 큰 파일 내려받기 · 25MB 까지 올리기
- Rust 정문이 10초 넘게 안 열리면 Python 이 8000 을 대신 엶 (`rust_server.front_guard`) - EA 잠금 확인이 끊기지 않게 · `/update` '🚪 정문'
- 🔒 Python 이 다시 켜지는 동안(업데이트 · 재시작) EA 잠금 확인(이 PC 에서 온 `GET /lock/status`)은 Rust 가 대신 답함
  - 잠금 판단은 Rust 것(Python 과 늘 맞춰 보는 그 판단) · 설정은 Python 이 마지막으로 보낸 것(10분 안) · 일일 손실 · 수동 잠금 종류는 Python 의 마지막 답
  - 바깥에서 온 요청 · nginx 를 거친 요청은 대신 안 함 (로그인 규칙은 Python) · `/update` 에 대신 답한 수
- Python 이 오류로 답한 뒤 닫은 연결로 다음 요청이 끊기면(보내자마자 끊김 - Python 은 받지 못함) 한 번 더 보냄
- 🧾 체결 보고 그림자 (`src/tshadow.rs`): EA 의 `POST /trades` 를 넘기기 전에 Python 이 거래 기록을 어떻게 바꿀지 Rust 가 계산 → Python 이 저장한 뒤 맞춰 봄 (Rust 는 안 씀)
  - `/update` 에 같음 · 다름 · 다르면 `logs/rust_trades_shadow.log` · 끄기 `data/rust_trades_shadow.off`
  - 2단계(만들어 둠 · 꺼짐): `data/rust_trades.on` 을 만들면 Rust 가 받아 저장하고 EA 에 바로 답함 → 기록한 뒤 할 일(알림 · 지침 · 근거 추정 · 추가 리밋 · 청산 정보)은 Python 에게 (`POST /internal/trade-after` - api/trade.py `_after`)
    - Python 이 꺼져 있으면 `data/rust_trade_events.jsonl` 에 모아 뒀다가 켜지면 순서대로 (10초마다)
    - 시험: 체결 400건 - Python 이 받았을 때와 거래 기록 · 답(200 · 500 · 중복) 모두 같음

## 💬 텔레그램 봇 (v0.18.240 ~)

- 1단계: **봇 메시지를 Rust 가 받음** (getUpdates · `rust/server/src/tg.rs`) → 받은 것은 Python 에게 그대로 넘김 (`/internal/tg-update` - Python 의 원래 처리)
- 텔레그램은 한 봇을 한 프로그램만 받을 수 있어서, Rust 가 받기 시작할 때 Python 은 쉼 (`/internal/tg-takeover`)
- Rust 가 멈추면 `/rs/health` 의 jobs 에서 telegram_poll 이 빠짐 → **Python 이 15초 안에 다시 직접 받음** (그 사이 메시지는 텔레그램에 남아 있다가 받음)
- 같은 메시지는 한 번만 처리 (번호로 확인) · 받은 순서대로
- 끄고 싶으면 `data/rust_tg.off` 파일을 만들고 서버를 다시 켜면 Python 이 계속 받음
- 2단계 (v0.18.241 ~): **명령을 Rust 가 직접 처리** (`rust/server/src/tgcmd.rs`) - Rust 가 답한 뒤 Python 에게는 '처리했음' 으로 알려 기록만 (고정 현황 위치 · 최근 대화방)
  - 지금: `/노트` 보기 (메인 대화방 · `/노트 추가` · 도움말 · 긴 노트는 Python) · `/도움말` 목차 · `/기부` 보기 (v0.18.242 - 넣기 · 지우기 · 기부 몫 켜 둔 경우는 Python) · `/되돌림` 보기 (v0.18.243 - 시세를 워커에게 묻고 Rust 가 계산 · 켜기 · 끄기 · 레벨 바꾸기는 Python) · `/중요도` 보기 (v0.18.245 - 알림 목록 지문이 Python 과 같을 때만)
  - v0.18.246 (Rust 0.21.0): `/알림방` · `/자동손절` · `/물타기` · `/손절없음` · `/트레일` · `/목표` · `/체결차트` · `/장기` · `/쌍봉` · `/역방향` 보기 · 바꾸기 + `/중요도` · `/되돌림` 바꾸기 + `/노트 추가` (`rust/server/src/alerts.rs` · `tgset.rs`)
    - 바꾸기는 Rust 가 인자를 읽고, **저장은 Python 에게 맡김** (`/internal/save` - 각 모듈의 save_cfg 그대로) → settings.json 은 Python 한 곳만 씀
  - v0.18.247 (Rust 0.22.0): 💱 원화 환율을 Rust 가 받음 (`src/fx.rs` · 30분마다 · Python 은 `/rs/fx` 값을 1분마다 가져와 씀) + `/원화`
  - v0.18.247: 💾 `/백업` · 매일 자동 백업을 Rust 가 (`src/backup.rs` · zip 안 내용은 Python 과 똑같음 · Rust 가 봇을 받고 있을 때만)
  - `/묶기` 는 Python 에 남음 - Python 이 체결 보고를 받으며 남기는 기록이라, 체결 받기를 Rust 로 옮길 때 같이
  - 📊 실시간 현황 1단계 (v0.18.248): Rust 가 글 · 버튼을 만드는 부분 (`src/live.rs`) - Python 이 1분에 한 번 자기 재료(계좌 정보 · 포지션 · 잠금 · 원웨이 · BOB · EA · 출금 줄)를 주고 같은 글이 나오는지 맞춰 봄 (`/update` '📊 실시간 현황 그림자') · 보내는 건 아직 Python
  - 📊 2단계 (같은 배포): 그림자에서 **20번 같고 한 번도 다르지 않으면** Rust 가 재료를 직접 모아 글 · 버튼을 만듦 (`GET /rs/live/build`)
    - Rust: 잠금을 켠 계좌 (DB) · 워커에게 계좌 정보 · 포지션 (계좌마다 함께)
    - Python 에게 (`/internal/live-extras`): 잠금 상태 · EA 경고 · 출금 줄 · 원웨이 · BOB (Python 이 들고 있는 것)
    - 고정 메시지 고치기 · 위치 기록은 그대로 Python (상태 파일을 한 곳만 씀) · 10분에 한 번은 Python 이 직접 만들어 그림자로 맞춰 봄
    - Rust 가 실패하면 그때그때 Python 이 만듦 · `/update` '📊 실시간 현황은 Rust 가 만듦 N번'
  - 버튼 (v0.18.249 · `src/tgbtn.rs`): 메인 대화방의 `fx:` (원화 켜기·끄기) · `al:` (/중요도 바꾸기·쪽) · `ar:` (/알림방 바꾸기·쪽) · `hp:` (/도움말 문서 - `src/help.rs`) - 긴급 알림 시험 · 그 밖의 버튼은 Python
  - 명령 (v0.18.249): `/근거방` · `/매물대방` · `/일지방` · `/흐름방` (방 정하기 · 끄기 · 보기 - 그 방에 시험 글을 보낸 뒤 저장) · `/증거금` (보기 · 알림 단계 · 잠금 - 계좌마다 지금 사용률은 Rust 가 워커에게) · `/현황방` 은 현황을 바로 옮겨야 해서 Python
  - `/update` 에 'Rust 가 직접 답한 명령 N번'
- 다음: 명령을 더 → 📊 실시간 현황 → 무거운 명령 · 버튼
