# NOAHSOFT Browser 아키텍처

## 1. 기술 스택 결정

| 영역 | 결정 | 근거 |
|---|---|---|
| 언어 | Rust (edition 2021, MSRV 1.82) | `webview2-com` 0.39 의 MSRV 와 맞춤 |
| 웹 엔진 | WebView2 (`webview2-com` 0.39.1, `windows` 0.62.2) | WebView2 COM API 를 직접 호출 → TrySuspend, MemoryUsageTargetLevel, 프로세스 정보, CDP 등 저수준 기능을 제한 없이 사용 |
| GUI | Win32 네이티브 컨트롤 (Tab Control, Button, Edit, Status Bar) | Tauri/wry 는 UI 를 WebView 로 그리므로 페이지용 WebView2 와 별개로 UI 용 WebView2 인스턴스(및 렌더러 프로세스)가 생긴다. 네이티브 컨트롤은 추가 렌더러 프로세스가 없다 |
| 비동기 런타임 | **Phase 1 에서는 사용하지 않음** | WebView2 는 UI 스레드의 Win32 메시지 루프에서 콜백을 호출한다. Phase 1 에는 별도 I/O 가 없어 Tokio 가 불필요하다. Phase 3 MCP 서버(stdio)도 요청을 순서대로 하나씩 처리하므로 전용 스레드의 블로킹 읽기로 충분했다. UI 스레드와는 채널과 창 메시지로 연결한다 |
| 로깅 | `tracing` + `tracing-subscriber`(fmt) | 파일 출력, 기본 기능만 활성화 |
| 상태 저장 | Phase 1 없음 | 방문 기록/세션 복구(Phase 4)에서 SQLite 또는 파일 기반을 결정 |

외부 의존성은 위 크레이트와 그 전이 의존성뿐이다. URL 파싱 크레이트 등은 쓰지 않고 주소창 해석에 필요한 최소 규칙만 직접 구현했다.

### WebView2 API 지원 확인

`webview2-com-sys` 0.39.1 바인딩(`bindings.rs`)에서 다음 API 존재를 확인했다.
런타임별 실제 동작은 대상 Windows 에서 검증이 필요하다 (이 저장소의 빌드 환경은 Linux 이므로 **실행 미검증**).

| 기능 | 인터페이스 / 함수 | Phase 1 사용 |
|---|---|---|
| 환경 생성 (UDF 지정) | `CreateCoreWebView2EnvironmentWithOptions` | 사용 |
| 런타임 버전 확인 | `GetAvailableCoreWebView2BrowserVersionString` | 사용 (시작 시 검사) |
| 컨트롤러 생성 | `ICoreWebView2Environment::CreateCoreWebView2Controller` | 사용 |
| 표시/숨김, 영역 | `ICoreWebView2Controller::SetIsVisible`, `SetBounds` | 사용 |
| 렌더러 일시 중지 | `ICoreWebView2_3::TrySuspend` / `Resume` / `IsSuspended` | 어댑터에 구현, UI 미연결 (Phase 2) |
| 메모리 목표 수준 | `ICoreWebView2_19::SetMemoryUsageTargetLevel` | 사용 (숨긴 탭 LOW, 활성 탭 NORMAL) |
| 프로세스 목록 | `ICoreWebView2Environment8::GetProcessInfos` | 사용 (메모리 표시) |
| 프로세스 상세(프레임별) | `ICoreWebView2Environment13::GetProcessExtendedInfos` | 미사용 (Phase 2 탭별 추정) |
| 오디오 재생 감지 | `ICoreWebView2_8::add_IsDocumentPlayingAudioChanged` | 사용 (절전 보호 플래그) |
| 다운로드 이벤트 | `ICoreWebView2_4::add_DownloadStarting` | 미사용 (Phase 4) |
| CDP | `ICoreWebView2::CallDevToolsProtocolMethod` | MCP 의 클릭/입력/스크린샷에 사용 |
| 스크린샷 | CDP `Page.captureScreenshot` (`CapturePreview` 대신: base64 로 바로 받고 영역·배율을 지정할 수 있음) | MCP 에 사용 |
| 단축키 | `ICoreWebView2Controller::add_AcceleratorKeyPressed` | 사용 |

상위 인터페이스(`_3`, `_8`, `_19`, `Environment8`)는 `QueryInterface`(`cast`)로 얻고, 실패하면 기능을 건너뛴다.

## 2. 계층 구조

```
┌──────────────────────── noah-browser (exe) ───────────────────────┐
│ Human Interface: Win32 창/컨트롤, 메시지 루프, 단축키(commands.rs) │
│ App: Core 결정 → 엔진 호출, 엔진 이벤트 → Core 갱신               │
│        (향후) AI Interface: MCP 서버 → 같은 App 명령 경로         │
└───────────────┬─────────────────────────────┬─────────────────────┘
                │                             │
     ┌──────────▼──────────┐       ┌──────────▼───────────┐
     │ noah-core           │       │ noah-webview2        │
     │ 탭 상태 머신/관리    │       │ Environment(공유)    │
     │ 주소 해석/보안 규칙  │       │ WebViewTab(탭별)     │
     │ 메모리 집계          │       │ 프로세스 메모리 측정  │
     │ 프로필 경로          │       │ (COM 은 이 안에만)   │
     └─────────────────────┘       └──────────────────────┘
```

- **Core 는 엔진을 모른다.** 상태 전환은 [`EngineAction`](../crates/noah-core/src/tab.rs)(Show/Hide/Suspend/Release/Recreate…)을
  반환하고, 앱 계층이 그것을 어댑터 호출로 옮긴다. 미래에 다른 엔진을 추가할 때 Core 는 바뀌지 않는다.
- **어댑터는 COM 타입을 밖으로 내보내지 않는다.** 앱은 `WebViewTab::navigate()` 같은 Rust API 만 쓴다.
- 엔진 공통 trait 는 아직 두지 않았다. 엔진이 하나뿐인 지금 trait 를 만들면 WebView2 에 맞춘 추상화가 굳어지므로,
  두 번째 엔진이 필요해질 때 어댑터 API 를 바탕으로 추출한다.

## 3. 스레딩과 재진입

- 모든 UI 와 WebView2 호출은 **STA 로 초기화한 단일 UI 스레드**에서 실행된다.
- WebView2 콜백(완료/이벤트)은 앱 상태를 직접 빌리지 않고 스레드 로컬 큐에 [`AppEvent`](../crates/noah-browser/src/win/mod.rs)를
  넣은 뒤 `WM_APP_WAKE` 를 게시한다. 창 프로시저가 큐를 비우며 앱 상태를 갱신한다.
  - 이유: `SetWindowPos`, `SetWindowTextW` 같은 호출은 창 프로시저로 동기 재진입하고, 이때 `RefCell` 을 다시 빌리면 패닉한다.
  - 재진입 중 받은 `WM_SIZE` 는 `WM_APP_RELAYOUT` 으로 다시 게시하고, `WM_APP_WAKE` 는 재게시한다.
  - 모달 대화상자는 앱 상태를 빌리지 않은 상태에서만 띄운다 (모달 루프 중 메시지 손실 방지).
- 이벤트 핸들러 클로저는 WebView/컨트롤러를 캡처하지 않고 `TabId` 만 캡처한다 → COM 순환 참조 없음.
- `extern "system"` 경계 밖으로 패닉이 나가지 않도록 창 프로시저와 콜백 경로에서 `unwrap`/`expect` 를 쓰지 않는다.
  릴리스 빌드는 `panic = "abort"` 이며 패닉 훅이 로그를 남긴다.

### 자원 해제 순서

1. `WM_DESTROY` → 스레드 로컬에서 `App` 을 꺼내 빌림 밖에서 drop
2. `App::drop` → 타이머 해제 → 모든 `WebViewTab` drop (각각 `remove_*` 로 핸들러 해제 → `Controller::Close()`) → `Environment` 해제
3. 메시지 루프 종료 후 큐에 남은 이벤트(늦게 도착한 컨트롤러 등) 해제 → `CoUninitialize`
4. GDI 폰트는 `Fonts::drop` 에서 `DeleteObject`

## 4. 탭 생명주기

상태: `ACTIVE`, `IDLE`, `SUSPENDED`, `UNLOADED`, `CLOSED` ([tab.rs](../crates/noah-core/src/tab.rs))

| 전환 | 엔진 동작 | 비고 |
|---|---|---|
| IDLE → ACTIVE | Show | |
| ACTIVE → IDLE | Hide | 다른 탭 활성화 시 자동 |
| IDLE → SUSPENDED | Suspend | `TrySuspend` 는 숨긴 WebView 에만 동작하므로 ACTIVE 에서 직접 불가 |
| SUSPENDED → IDLE / ACTIVE | Resume / ResumeAndShow | |
| IDLE·SUSPENDED → UNLOADED | Release | WebView 해제, URL·제목만 보관 |
| UNLOADED → IDLE / ACTIVE | Recreate / RecreateAndShow | 저장된 URL 로 새 WebView 생성 |
| 모든 상태 → CLOSED | Destroy (UNLOADED 면 없음) | 종단 상태 |

**보호 규칙** (전환 주체가 자동 정책 `Policy` 또는 `Ai` 일 때 거부):

| 보호 조건 | 절전 차단 | 언로드 차단 | AI 의 탭 종료 차단 |
|---|---|---|---|
| 절전 예외 지정 | ✔ | ✔ | |
| 활성 AI 작업 | ✔ | ✔ | ✔ |
| 미디어 재생 | ✔ | ✔ | |
| 입력 중인 폼 | | ✔ | ✔ |
| 진행 중인 다운로드 | | ✔ | ✔ |

- 절전은 DOM/JS 상태를 보존하므로 폼 입력·다운로드는 절전을 막지 않는다. 언로드는 페이지 상태를 버리므로 모두 막는다.
- 자동 정책은 탭을 닫을 수 없다. 사용자(`User`)의 명시적 요청은 허용하되, `Protection::unload_risk()` 가 있으면 UI 가 확인해야 한다 (Phase 2).
- Phase 1 에서 실제로 쓰는 전환은 ACTIVE ↔ IDLE, → CLOSED 이고, 미디어 재생 플래그는 이미 엔진 이벤트로 갱신된다.

**언로드 복원 범위** (Phase 2 구현 시 기준):

| 복원됨 | 복원되지 않음 |
|---|---|
| URL, 제목 | 스크롤 위치, 폼 입력값, JS 실행 상태, `sessionStorage`, 뒤로/앞으로 기록 |
| 영속 쿠키, `localStorage`, IndexedDB (UDF 에 남음) | 브라우저 프로세스가 재시작된 경우 세션 쿠키 |

### 브라우저 프로세스 종료 시 복구

WebView2 브라우저 프로세스가 끝나면 같은 환경의 모든 WebView 가 `ProcessFailed(BrowserExited)` 를 알린다. 앱은 첫 알림에서:

1. 엔진 세대 번호를 올린다. 엔진 이벤트와 생성 완료에는 만든 시점의 세대가 붙어 있어, 죽은 WebView 가 늦게 보낸 이벤트는 버린다.
2. `TabManager::engines_lost()` 로 백그라운드 탭을 UNLOADED 로 바꾼다. 페이지 상태는 이미 사라졌으므로 보호 조건(폼 입력,
   다운로드)과 무관하며, 엔진에서 얻은 보호 조건은 지운다. 활성 탭은 ACTIVE 를 유지한다.
3. 죽은 WebView 와 환경을 해제하고 환경을 다시 만든다. 준비되면 활성 탭만 저장된 URL 로 다시 만든다.
   생성이 실패하면(이전 프로세스가 프로필 폴더를 아직 잡고 있는 경우 등) 1초 간격으로 3번까지 재시도한다.
4. 기다리던 MCP 호출은 결과가 오지 않으므로 바로 오류로 끝낸다.

2분 안에 3번 넘게 죽으면 반복을 막기 위해 자동 복구를 멈추고 상태 표시줄로 안내한다.

## 5. 메모리

### Phase 1 에서 적용한 것

- **환경 공유**: 모든 탭이 하나의 `Environment`(브라우저 프로세스, UDF)를 공유한다.
  단, Chromium 사이트 격리 때문에 렌더러 프로세스는 사이트별로 분리될 수 있어 환경 공유가 렌더러 공유를 보장하지 않는다.
- **UI 용 WebView 없음**: 네이티브 컨트롤 사용.
- **숨긴 탭**: `SetIsVisible(false)` + `MemoryUsageTargetLevel = LOW`. 활성화 시 NORMAL 로 복귀.
- **최소화**: 활성 탭도 숨긴다.
- **페이지↔호스트 채널 비활성화**: `IsWebMessageEnabled = false`, `AreHostObjectsAllowed = false`.
- 원격 디버깅 포트 미사용, 검증되지 않은 Chromium 플래그 미사용.

### 메모리 측정

- 앱 프로세스: `GetProcessMemoryInfo(GetCurrentProcess())`
- WebView2 프로세스: `GetProcessInfos()` 로 PID·종류(브라우저/렌더러/GPU/유틸리티/기타)를 얻어 각각 `GetProcessMemoryInfo`
  (`PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ`, 실패 시 `PROCESS_QUERY_LIMITED_INFORMATION` 만으로 재시도)
- 지표:
  - **Private Bytes**: 프로세스 전용 커밋 메모리. 공유 페이지를 포함하지 않아 합산 시 중복이 적다 → 합계 표시 기준
  - **Working Set**: 공유 DLL·공유 메모리 페이지가 프로세스마다 중복 집계되므로 **합계는 실제 물리 메모리 사용량보다 크다** (참고용, trace 로그)
- Rust Core 와 GUI 는 같은 프로세스이므로 OS 수준에서 분리 측정할 수 없다 → "앱" 하나로 보고.
- 탭별 추정 메모리는 Phase 2 (`GetProcessExtendedInfos` 의 프레임-프로세스 대응 사용 예정). 사이트 격리로 한 렌더러가 여러 탭을 맡거나
  한 탭이 여러 렌더러를 쓸 수 있어 "추정"으로만 표시할 예정이다.

## 6. 보안 결정 (Phase 1)

| 위험 | 대응 |
|---|---|
| 주소창 `javascript:`/`data:`/`file:` 등 | http(s), `about:blank` 외 스킴 차단 (`address::resolve`) |
| `user@host` 형태 피싱 입력 | URL 로 추정하지 않고 검색으로 처리 |
| 웹페이지의 새 창 요청 | 팝업 창을 만들지 않음(`Handled=true`). 사용자 조작 없는 요청 차단, http(s)/`about:blank` 만 새 탭으로 열기 |
| 웹페이지 → 네이티브 코드 경로 | WebMessage, Host Object 비활성화 |
| 다른 로컬 프로세스의 세션 탈취 | `--remote-debugging-port` 미사용. AI 제어는 향후 프로세스 내부 CDP 로만 |
| 프로필 경로 조작 | 프로필 이름은 `[A-Za-z0-9_-]{1,64}`, Windows 예약 이름 거부 |
| UDF 공유/권한 문제 | 실행 파일 옆 기본 UDF 대신 `%LOCALAPPDATA%` 아래 사용자별 경로 |
| 명령줄 URL | 주소창과 같은 규칙으로 검증 |
| 탭 제목에 의한 UI 혼란 | 제목은 텍스트로만 표시, 탭 라벨의 `&` 이스케이프 |
| 설치 프로그램이 내려받은 파일 실행 | Microsoft 고정 링크(HTTPS)에서 받은 WebView2 부트스트래퍼의 Authenticode 서명을 `WinVerifyTrust` 로 확인한 뒤에만 실행 |
| 설치 프로그램 권한 상승 | `asInvoker` 매니페스트, 사용자 폴더와 HKCU 에만 씀. 제거는 설치한 파일만 지우고 폴더는 비어 있을 때만 삭제 |

MCP 관련 보안 중 기본 비활성(`--mcp`), JS 실행 권한(`--mcp-allow-evaluate`), 호출 로그, 보호된 탭의 닫기 거부는 구현되었다. 도구별 사용자 승인과 탭/프로필 제한은 아직 없다 (ROADMAP 참고).
웹페이지 텍스트는 AI 에게 전달할 때 항상 "신뢰할 수 없는 데이터"로 표시하고, MCP 정책 결정은 웹페이지 내용과 무관하게 Core 의 규칙으로만 내린다.

## 7. 테마 (밝게/어둡게)

UI 를 Win32 네이티브 컨트롤로 그리므로, Windows 앱 모드(`HKCU\...\Themes\Personalize\AppsUseLightTheme`)를 직접 읽어 맞춘다
([`win/theme.rs`](../crates/noah-browser/src/win/theme.rs)).

| 부분 | 어두운 테마에서 |
|---|---|
| 제목 표시줄 | `DwmSetWindowAttribute(DWMWA_USE_IMMERSIVE_DARK_MODE)` (Windows 10 1809~1909 는 19번 속성으로 재시도) |
| 툴바 버튼 | 시스템 비주얼 스타일 `DarkMode_Explorer` |
| 주소창 | `DarkMode_CFD` 테두리 + `WM_CTLCOLOREDIT` 색 |
| 탭 표시줄, 상태 표시줄 | 어두운 비주얼 스타일이 없어 서브클래스(`SetWindowSubclass`)의 `WM_PAINT` 에서 메모리 DC 에 직접 그림 |
| 메인 창 배경(툴바 영역) | `WM_ERASEBKGND` |

- 밝은 테마와 고대비 모드에서는 직접 그리지 않고 기존 시스템 그리기를 그대로 쓴다 (기존 모양과 접근성 유지).
- 색은 UI 스레드의 thread-local 에 두어, 앱 상태를 빌리지 않고(재진입 중에도) 그린다. 설정 변경 알림
  (`WM_SETTINGCHANGE` "ImmersiveColorSet", `WM_THEMECHANGED`, `WM_SYSCOLORCHANGE`)은 `WM_APP_THEME` 으로 미뤄 적용한다.
- 웹페이지 색은 WebView2 기본값(Auto)이 Windows 설정을 따른다. `NOAH_THEME` 로 고정하면 프로필의 `PreferredColorScheme` 도 맞춘다.

## 8. 배포 (설치 프로그램)

`noah-setup` 크레이트가 `noah-browser-setup.exe` 를 만든다. 빌드 시 `NOAH_SETUP_PAYLOAD` 로 받은 `noah-browser.exe` 를
`include_bytes!` 로 넣으므로 설치 파일 하나로 배포한다 (외부 설치 도구 없음, `cargo` 만으로 빌드·CI 가능).
MSI/Inno Setup 대신 직접 만든 이유: 빌드 환경(로컬, self-hosted CI)에 별도 도구를 두지 않고, 하는 일이
파일 2개 복사·바로 가기·HKCU 제거 정보·WebView2 부트스트래퍼 실행뿐이라 작게 유지할 수 있어서다.
관리자 권한 설치(모든 사용자), 자동 업데이트, 코드 서명은 아직 없다.

## 9. unsafe 사용

`unsafe` 는 Win32/COM FFI 호출에만 쓰며, 각 블록에 `// SAFETY:` 로 근거를 적었다. Core 크레이트에는 `unsafe` 가 없다.
주요 사례:

- COM 메서드 호출 (`windows`/`webview2-com` 바인딩이 모두 `unsafe fn`)
- `WM_NOTIFY` 의 `lParam` → `NMHDR`, `WM_DPICHANGED` 의 `lParam` → `RECT` 역참조 (Win32 메시지 규약)
- `PROCESS_MEMORY_COUNTERS_EX` 를 `PROCESS_MEMORY_COUNTERS` 포인터로 전달 (확장 구조체, `cb` 에 실제 크기 전달)
- `SendMessageW` 로 스택 버퍼 포인터 전달 (호출 동안만 유효, 컨트롤이 복사)
