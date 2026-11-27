# 진행 현황과 로드맵

## Phase 1 검증 현황

개발 환경은 Linux 컨테이너이며 Windows 실행 환경이 없다. 따라서 아래처럼 구분한다.

| 항목 | 상태 | 방법 |
|---|---|---|
| Core 단위 테스트 (상태 머신, 탭 관리, 주소 해석, 메모리 집계, 프로필 경로) | ✅ 통과 (43개) | `cargo test --workspace` (Linux) |
| 단축키 매핑 테스트 | ✅ 통과 (3개) | 같음 |
| Windows MSVC 타깃 컴파일 + clippy | ✅ 경고 없음 | `cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc` |
| Windows GNU 타깃 링크 (실행 파일 생성) | ✅ PE32+ GUI 실행 파일 생성 | `cargo build --release --target x86_64-pc-windows-gnu` (mingw-w64) |
| Windows MSVC 네이티브 fmt·clippy·테스트·릴리스 빌드 (정적 WebView2 로더, 매니페스트 포함) | ✅ 통과 (self-hosted Windows 러너) | `.github/workflows/ci.yml` |
| 실제 실행: 창 생성, WebView2 초기화, 탐색, 제목 갱신, 새 탭, 탭 전환, 종료 정리(잔여 `msedgewebview2.exe` 없음) | ✅ 확인 (Windows 11, Runtime 157) | 실행 후 창 제목·프로세스·로그 확인 |
| 자동 절전 → 언로드 → 복원, 절전 → 재개 | ✅ 확인 (같은 환경) | `NOAH_SUSPEND_SECS=6`, `NOAH_UNLOAD_SECS=20` 으로 실행, 로그와 렌더러 프로세스 수 확인 |
| 폼 입력 보호(값이 바뀐 폼이 있으면 절전만 하고 언로드하지 않음), 다운로드 보호(끝난 뒤 언로드) | ✅ 확인 (같은 환경) | 로컬 테스트 서버의 폼 페이지와 40초짜리 다운로드로 확인 |
| MCP: stdio 연결, 도구 8종(+`browser_evaluate`), URL 차단, 폼 보호에 의한 닫기 거부, 절전된 탭 자동 재개, 연결 종료 후 계속 실행 | ✅ 확인 (같은 환경) | Python MCP 클라이언트로 `noah-browser.exe --mcp` 를 띄워 호출 |
| MCP 클릭/입력/스크린샷: 선택자·좌표 클릭, 덮어쓰기·Enter 입력, 한글 입력, 탭 전환 직후 클릭(8/8), 숨겨진 탭 거부, 배율 125% 에서 스크린샷 좌표 일치 | ✅ 확인 (같은 환경) | 로컬 테스트 페이지에 MCP 로 조작 후 `browser_get_text` 와 스크린샷으로 확인 |
| 어두운 테마: 제목 표시줄, 탭(여러 개/선택), 툴바 버튼, 주소창(힌트 문구 포함), 상태 표시줄. `NOAH_THEME=light` 에서 기존 모양 유지 | ✅ 확인 (Windows 11 앱 모드 어둡게) | 실행 후 창 캡처로 확인 |
| 브라우저 프로세스 강제 종료 복구: 3번까지 매번 새 브라우저 프로세스로 활성 탭 재생성(약 0.35초), 백그라운드 탭은 언로드 표시, 복구 안내 표시, 2분 안에 4번째 종료 시 자동 복구 중단 안내 후 정상 종료 | ✅ 확인 (같은 환경) | 실행 중 `msedgewebview2.exe` 브라우저 프로세스를 `Stop-Process` 로 종료하며 로그·창 캡처 확인 |
| 세션 복구: 타이머 저장, 3개 탭 복원(활성 탭만 WebView 생성, 나머지 언로드 표시), 명령줄 URL 은 되살린 탭 뒤에 새 탭, `NOAH_RESTORE_SESSION=0` 이면 파일을 건드리지 않음 | ✅ 확인 (같은 환경) | 세션 파일과 로그, 창 캡처로 확인 |
| 설치 프로그램: 조용한 설치, 파일 해시 일치, 시작 메뉴 바로 가기, 제거 정보 등록, 설치된 브라우저 실행, 실행 중 덮어쓰기 거부(종료 코드 1), `uninstall.exe` 로 제거(폴더·바로 가기·레지스트리 정리, 상위 폴더 보존), 남은 임시 사본 정리, `asInvoker` 매니페스트 | ✅ 확인 (같은 환경) | `noah-browser-setup.exe --quiet --dir <임시 폴더>` 후 확인. CI 에서도 설치/제거 스모크 테스트 |
| 실행 중 Windows 앱 모드 전환 즉시 반영, 고대비 모드, Windows 10 의 제목 표시줄 | ❌ **미검증** | 설정 > 개인 설정 > 색 에서 전환하며 확인 |
| WebView2 Runtime 이 없는 PC: 설치 프로그램의 부트스트래퍼 내려받기·서명 확인·설치, 브라우저 시작 시 설치 페이지 안내 | ❌ **미검증** | Runtime 이 없는 깨끗한 Windows 10/Server VM 필요 |
| 단축키, 뒤로/앞으로, 팝업 차단, 메모리 표시 값의 정확성 | ❌ **미검증** | 아래 체크리스트로 수동 확인 필요 |
| DPI 변경, 최소화/복원, Segoe MDL2 Assets 미설치 시 대체 글리프 | ❌ **미검증** | |
| 샌드박스 렌더러 프로세스의 메모리 조회 권한 | ❌ **미검증** | 실패 시 "측정 실패 N" 으로 표시됨 |

### Windows 수동 확인 체크리스트

1. `noah-browser.exe` 실행 → 빈 탭, 주소창 포커스
2. `example.com` 입력 + Enter → `https://example.com` 로드, 탭 제목/창 제목 갱신
3. 검색어 입력 → 검색 결과, `javascript:alert(1)` 입력 → 상태 표시줄에 차단 메시지
4. `Ctrl+T` × 3, `Ctrl+Tab`, `Ctrl+1`, `Ctrl+Shift+PgDn`, `Ctrl+W` 동작 (페이지 포커스/주소창 포커스 각각)
5. 링크 클릭 후 뒤로/앞으로 버튼 활성화와 동작, 로딩 중 새로고침 버튼이 중지로 바뀌는지
6. `target="_blank"` 링크 → 새 탭, 스크립트 팝업 → 차단 메시지
7. 상태 표시줄 메모리 표시가 5초마다 갱신되고, 작업 관리자의 WebView2 프로세스와 대략 일치하는지
8. 다른 DPI 모니터로 창 이동, 최소화/복원
9. 창 닫기 후 `msedgewebview2.exe` 프로세스가 남지 않는지, 로그에 "자원 정리 완료" 기록

## 알려진 문제 / 제한

- 탭 드래그 재정렬, 탭 가운데 클릭 닫기, 버튼 툴팁 없음 (단축키로 대체)
- 버튼 텍스트가 아이콘 글리프라 화면 낭독기에서 의미 있는 이름이 읽히지 않음 (접근성 개선 필요)
- 새 창 요청을 새 탭으로 처리하므로 `window.open()` 은 `null` 을 반환한다 → `window.opener` 를 쓰는 OAuth 팝업 흐름이 동작하지 않을 수 있음.
  사용자 조작 없는 팝업은 차단한다 (보수적 기본값).
- `Ctrl+클릭` 으로 연 링크도 즉시 활성화된다 (백그라운드 열기 미지원)
- 창이 다시 활성화되면 주소창에 있던 포커스가 페이지로 이동한다
- WebView2 브라우저 프로세스가 종료되면 자동으로 다시 시작하지만, 모든 탭의 페이지 상태(입력 내용, 스크롤, 뒤로/앞으로 기록)와
  진행 중이던 다운로드는 잃는다. 렌더러(탭) 프로세스만 종료된 경우는 아직 새로고침(F5) 안내만 한다
- 권한 요청(카메라/위치 등), 다운로드, 인증서 오류 화면은 WebView2 기본 UI 를 그대로 사용
- 설정 화면 없음: 검색 엔진(Google)과 `c:` 접두어의 ChatGPT 주소는 코드 상수(`DEFAULT_SEARCH_TEMPLATE`, `GPT_TEMPLATE`)
- 창을 닫을 때 입력 중인 폼이 있어도 확인하지 않음
- GNU 빌드는 `WebView2Loader.dll` 동반 배포 필요, 클래식 컨트롤 스타일
- 어두운 테마에서 탭에 마우스를 올렸을 때 강조 표시가 없고, 상태 표시줄 크기 조절 손잡이가 그려지지 않는다 (기능은 동작)
- 빈 탭(`about:blank`)과 배경색을 정하지 않은 페이지는 어두운 테마에서도 흰색 (WebView2 기본 배경을 바꾸면 그런 페이지의 검은 글자가 안 보이게 되어 그대로 둠)
- 설치 프로그램: 현재 사용자 설치만 지원, 코드 서명 없음(SmartScreen 경고 가능), 자동 업데이트 없음.
  제거 후 `%TEMP%` 에 제거 프로그램 사본 하나가 남았다가 다음 설치/제거 때 지워진다

## Phase 2 — 메모리 관리 (진행 중)

완료: 1 (절전/재개 연결), 2 (언로드/복원), 3 중 유휴 시간 기반 자동 정책
(기본 절전 5분, 언로드 30분. 환경 변수 `NOAH_SUSPEND_SECS`, `NOAH_UNLOAD_SECS` 로 변경, 0 이면 끔).
4 중 폼 입력 감지(숨겨진 탭을 절전/언로드하기 직전에 `ExecuteScript` 로 현재 값과 기본값을 비교)와
다운로드 추적(`DownloadStarting` + `StateChanged`)도 완료.
남음: 3 의 메모리 임계값·절전 예외 설정·시스템 메모리 압박 감지, 4 의 사용자 종료 시 확인 대화상자, 5, 6, 그리고 7 의 나머지 항목.
폼 입력 감지의 한계: 최상위 문서만 검사한다 (iframe 과 `contenteditable` 편집기는 감지하지 못함).
스크립트로 값을 채우는 페이지는 입력이 없어도 보호될 수 있고, 검사 스크립트가 실행되지 않는 문서는 입력이 없는 것으로 본다.
절전 중 탭에 대한 내비게이션/스크립트 요청은 아직 경로가 없다 (Phase 3 의 MCP 에서 필요).

1. **절전/재개 연결**
   - `EngineAction::Suspend` → `WebViewTab::try_suspend()` 호출, 결과가 실패/거부면 `TabManager::revert_state(id, Idle)`
   - `Resume`/`ResumeAndShow` → `resume()` 후 표시
   - 절전 중 탭에 내비게이션/스크립트 요청이 오면 먼저 재개
2. **언로드/복원**
   - `Release` → `WebViewTab` drop, `EngineSlot::Unloaded` 추가
   - `Recreate`/`RecreateAndShow` → `spawn_engine` + 저장 URL 로 이동, 탭 라벨에 언로드 표시
3. **자동 정책**
   - 설정: 절전까지 유휴 시간(기본 5분), 언로드까지 유휴 시간(기본 30분), 메모리 임계값(Private 합계), 절전 예외 탭
   - 타이머에서 `TabManager::lru_candidates()` 로 후보 선정 → 임계값 초과 시 언로드 우선
   - 시스템 메모리 압박 감지 (`GlobalMemoryStatusEx` 또는 메모리 리소스 알림) 검토
4. **보호 플래그 수집**
   - 폼 입력: 페이지 스크립트 대신 CDP(`DOM`/`Runtime`)로 입력 요소 변경 여부 조회 방안 검토 (WebMessage 는 비활성 유지)
   - 다운로드: `DownloadStarting` + `StateChanged` 이벤트
   - 사용자 언로드 시 `unload_risk()` 확인 대화상자
5. **메모리 측정 고도화**
   - `GetProcessExtendedInfos` 로 렌더러-프레임 대응 → 탭별 추정 메모리
   - 상세 보기 창 (프로세스 종류별 Private/Working Set)
   - 측정값 CSV 기록 옵션 (부하 테스트용)
6. **부하 테스트 / 성능 평가 도구** (아래 계획)
7. Phase 1 미검증 항목 Windows 실기 검증 및 수정

## Phase 3 — AI 통합 (진행 중)

완료:

- `noah-mcp` 크레이트: stdio MCP 서버 (JSON-RPC, `initialize` / `tools/list` / `tools/call` / `ping`).
  요청을 순서대로 하나씩 처리하므로 Tokio 없이 전용 스레드의 블로킹 읽기로 구현했다 (계획에서 바뀐 점).
  UI 스레드와는 채널 + `WM_APP_MCP` 메시지로 통신한다.
- `--mcp` 로만 켜짐 (기본 비활성). 창 제목에 표시. 모든 호출을 로그에 기록 (감사 로그).
- 도구: `browser_list_tabs`, `browser_new_tab`, `browser_close_tab`, `browser_activate_tab`,
  `browser_navigate`, `browser_get_text`, `browser_suspend_tab`, `browser_resume_tab`.
  `browser_evaluate` 는 `--mcp-allow-evaluate` 가 있을 때만.
- AI 요청은 `TransitionCause::Ai` 로 상태 머신을 거친다. 닫기 전에 폼 입력을 검사하고,
  대기 중인 호출이 있는 탭은 `Protection::ai_task` 로 보호한다. 호출별 시간 제한 40초.

- 페이지 조작: `browser_list_elements`, `browser_click`, `browser_type`, `browser_screenshot`.
  CDP 를 프로세스 안에서만 호출한다 (`CallDevToolsProtocolMethod`, 원격 디버깅 포트 없음).
  입력은 `Input.dispatchMouseEvent` / `Input.insertText` / `Input.dispatchKeyEvent` 로 보내 실제 사용자 입력처럼 처리되고,
  스크린샷은 `Page.captureScreenshot` 을 CSS 픽셀 크기로 찍는다. `--mcp-read-only` 로 클릭/입력을 끌 수 있다.
  알게 된 점: 숨겨진 WebView 는 마우스/키 입력을 버리고 캡처가 끝나지 않을 수 있어 앞에 있는 탭에서만 허용한다.
  탭을 앞으로 가져온 직후에도 첫 프레임 전의 클릭이 버려져, 입력 전에 프레임을 기다린다 (최대 300ms).

남음:

- 드래그, 스크롤, 개별 키 입력, 전체 페이지 스크린샷, iframe 안의 요소 선택
- 사용자 승인 흐름: 처음 연결할 때와 위험 작업(스크립트 실행 등)마다 묻는 대화상자, 출처별 허용 정책
- 허용 탭/프로필 목록 (지금은 모든 탭이 대상)
- 사용자 입력 감지 시 AI 작업 일시 중지/취소, 탭별 작업 큐
- 감사 로그를 별도 파일로 분리
- 뒤로/앞으로/새로고침 도구, 탭별 다운로드 목록

원래 계획 (참고):


- `noah-mcp` 크레이트: Tokio 기반 stdio MCP 서버, UI 스레드와 채널로 통신 (UI 스레드는 Tokio 를 돌리지 않음)
- MCP 기본 비활성, 사용자 승인 후 활성, 허용 탭/프로필 목록, 감사 로그
- 도구: `browser_list_tabs` … `browser_resume_tab` (요구사항 목록), CDP 는 `CallDevToolsProtocolMethod` 로 프로세스 내부에서만
- 탭별 작업 큐, 타임아웃, 사용자 입력 감지 시 AI 작업 일시 중지/취소, 위험 작업 승인
- `browser_evaluate` 는 기본 거부, 사용자 승인 및 출처별 허용 정책
- AI 작업 중인 탭은 `Protection::ai_task` 로 자동 절전/언로드에서 보호 (Core 에 이미 반영)

## Phase 4 — 고도화 (진행 중)

완료:

- 어두운 테마: Windows 앱 모드를 따라 제목 표시줄과 브라우저 UI 를 어둡게 그림, 실행 중 전환 반영, `NOAH_THEME` 로 고정
  (자세한 방식은 [ARCHITECTURE.md](ARCHITECTURE.md#7-테마-밝게어둡게)).
- 설치 프로그램 `noah-browser-setup.exe` (`noah-setup` 크레이트): 사용자 단위 설치/제거, 시작 메뉴, "앱 및 기능" 등록,
  WebView2 Runtime 이 없으면 Microsoft 부트스트래퍼 설치 연결. CI 에서 빌드하고 설치/제거 스모크 테스트.
  브라우저도 Runtime 이 없으면 설치 페이지를 안내한다.
- 세션 복구: 열린 탭(URL, 제목, 활성 탭)을 `<프로필>\session.txt` 에 5초 주기(바뀐 경우만)와 종료 시 원자적으로 저장하고,
  다음 실행 때 활성 탭만 불러오고 나머지는 UNLOADED 로 되살린다 (`noah_core::session`, `TabManager::restore`).
  형식 검증과 손상 대비는 Core 단위 테스트로 확인. `NOAH_RESTORE_SESSION=0` 으로 끔.
  한계: 창이 하나뿐이라 창 위치/크기는 저장하지 않음, 여러 인스턴스를 동시에 띄우면 마지막에 저장한 쪽이 남음.
- 브라우저 프로세스 종료 시 환경 재생성: `ProcessFailed(BrowserExited)` 를 받으면 모든 탭의 엔진을 잃은 것으로 보고
  (`TabManager::engines_lost`: 백그라운드 탭은 보호 조건과 무관하게 UNLOADED, 엔진에서 얻은 보호 조건 해제)
  환경을 다시 만든 뒤 활성 탭만 다시 불러온다. 엔진 세대 번호로 죽은 WebView 의 늦은 이벤트를 버리고, 기다리던 MCP 호출은
  바로 오류로 끝낸다. 환경 생성 실패 시 1초 간격으로 3번 재시도, 2분 안에 3번 넘게 죽으면 자동 복구를 멈춘다.

남음:

- 방문 기록, 다운로드 관리(경로 검증), 프로필 관리(`CreateCoreWebView2ControllerWithOptions` + 프로필 이름)
- 설정 화면 (검색 엔진, 테마, 절전/언로드 시간), 탭 드래그
- 설치 프로그램: 코드 서명, 모든 사용자 설치, 자동 업데이트, 앱 아이콘

## 성능 평가 계획

측정 전에는 어떤 절감 수치도 주장하지 않는다.

- 대상: Chrome, Edge, NOAHSOFT Browser (같은 PC, 같은 날, 확장 프로그램 없음, 새 프로필, 로그인 없음)
- 기록: OS 빌드, CPU/RAM, 각 브라우저와 WebView2 Runtime 버전, 화면 해상도/DPI
- 지표: 프로세스 트리 전체의 Private Bytes 합계(주 지표), Working Set 합계(참고, 중복 집계 명시),
  CPU 사용률(30초 평균), 페이지 로드 시간(`NavigationCompleted` 까지), 절전/언로드 복구 시간
- 방법: 각 시나리오 3회 반복, 안정화 30초 후 측정, 중앙값 보고
- 시나리오:
  1. 브라우저만 실행
  2. 정적 사이트 1개
  3. JavaScript 중심 사이트 1개
  4. 사이트 5개 동시
  5. 사이트 10개 동시
  6. 10개 중 9개 절전
  7. 10개 중 9개 언로드
  8. MCP 반복 탐색 (Phase 3 이후)
- 결과는 `docs/benchmarks/<날짜>.md` 에 원시 수치와 함께 기록한다.
