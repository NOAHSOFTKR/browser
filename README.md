# NOAHSOFT Browser

Rust 로 작성한 저메모리 Windows 브라우저입니다. 사람이 직접 쓰는 일반 브라우저이면서,
이후 단계에서 AI 에이전트가 MCP(Model Context Protocol)로 **같은 탭, 같은 WebView2 인스턴스**를
제어할 수 있도록 설계합니다.

- 웹 엔진: Microsoft Edge WebView2 (`webview2-com` 0.39 + `windows` 0.62)
- UI: Win32 네이티브 컨트롤 (UI 를 그리기 위한 별도 WebView 없음)
- 대상: Windows 10/11, Windows Server (WebView2 Runtime 필요)

> 현재 상태: **Phase 2 진행 중 (자동 절전/언로드 동작)**. 메모리 절감 수치는 아직 측정하지 않았습니다.
> 검증 범위는 [docs/ROADMAP.md](docs/ROADMAP.md#phase-1-검증-현황)에 정리되어 있습니다.

## 구성

```
crates/
  noah-core/      엔진/GUI 독립 로직: 탭 상태 머신, 탭 관리, 주소 해석, 메모리 집계, 프로필 경로
  noah-webview2/  WebView2 어댑터 (Windows 전용): 환경 공유, 탭 컨트롤러, 이벤트, 프로세스 메모리
  noah-browser/   실행 파일: Win32 창/컨트롤, 메시지 루프, 단축키, 로깅
docs/
  ARCHITECTURE.md 기술 선택 근거, 계층 구조, 상태 머신, 메모리 측정, 보안 결정
  ROADMAP.md      검증 현황, 알려진 문제, Phase 2~4 작업 목록, 성능 평가 계획
```

## 요구 사항

- Windows 10 / Windows 11 / Windows Server (x64) — 대상 OS 에서의 실제 실행은 아직 미검증
- [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/)
  (Windows 11 에는 기본 포함, Windows 10/Server 는 설치가 필요할 수 있음)
- 빌드: Rust stable 1.82 이상, **MSVC 툴체인 권장** (`x86_64-pc-windows-msvc`, Visual Studio Build Tools)

## 빌드와 실행 (Windows)

```powershell
cargo build --release -p noah-browser
.\target\release\noah-browser.exe                  # 빈 탭으로 시작
.\target\release\noah-browser.exe example.com      # 시작 URL (주소창과 같은 규칙으로 해석)
```

- MSVC 빌드는 WebView2 로더를 정적으로 링크하므로 `noah-browser.exe` 하나만 배포하면 됩니다.
- GNU 툴체인(`x86_64-pc-windows-gnu`)으로 빌드하면 `WebView2Loader.dll` 이 필요합니다.
  빌드 출력의 `target/<target>/release/build/webview2-com-sys-*/out/x64/WebView2Loader.dll` 을
  실행 파일 옆에 복사하세요. GNU 빌드는 Common Controls v6 매니페스트를 넣지 않아 컨트롤이 클래식 스타일로 보입니다.
- 디버그 빌드는 콘솔 창이 함께 열립니다. 릴리스 빌드는 GUI 전용입니다.

### Linux 에서 확인 (개발용)

Linux 에서는 실행할 수 없지만 Core 테스트와 Windows 타깃 컴파일 검사는 가능합니다.

```bash
cargo test --workspace                                    # Core + 단축키 매핑 단위 테스트
rustup target add x86_64-pc-windows-msvc
cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc
# mingw-w64 가 있으면 링크까지 확인
cargo build --release -p noah-browser --target x86_64-pc-windows-gnu
```

## 사용법

| 동작 | 단축키 / UI |
|---|---|
| 새 탭 | `Ctrl+T`, 툴바 `+` |
| 탭 닫기 | `Ctrl+W`, `Ctrl+F4`, 툴바 `×` (마지막 탭을 닫으면 창이 닫힘) |
| 다음/이전 탭 | `Ctrl+Tab` / `Ctrl+Shift+Tab`, `Ctrl+PgDn` / `Ctrl+PgUp`, 탭 클릭 |
| 탭 이동(순서 변경) | `Ctrl+Shift+PgUp` / `Ctrl+Shift+PgDn` |
| N 번째 탭 / 마지막 탭 | `Ctrl+1`~`Ctrl+8` / `Ctrl+9` |
| 주소창 포커스 | `Ctrl+L`, `Alt+D`, `F6` |
| 이동 / 편집 취소 | 주소창에서 `Enter` / `Esc` |
| 뒤로 / 앞으로 | `Alt+←` / `Alt+→`, 툴바 버튼 |
| 새로고침 / 중지 | `F5`, `Ctrl+R`, 툴바 버튼 (로딩 중에는 중지) |

주소창 입력 규칙:

- `http://`, `https://` URL 과 `about:blank` 는 그대로 엽니다.
- `example.com`, `sub.example.co.kr/path` 처럼 호스트로 보이면 `https://` 를 붙입니다.
  `localhost`, IP 주소(`127.0.0.1:8080`, `[::1]`)는 `http://` 를 붙입니다.
- `c:` 로 시작하면 나머지를 질문으로 ChatGPT(`https://chatgpt.com/?q=...`)에 보냅니다. 예: `c: 러스트 소유권 설명`.
  `c:` 만 입력하면 ChatGPT 첫 화면을 엽니다. `C:\Windows` 처럼 드라이브 경로로 보이는 입력은 보내지 않고 차단합니다.
- 그 외 입력은 Google 에서 검색합니다.
- 보안상 `javascript:`, `file:`, `data:` 등 그 밖의 스킴은 주소창에서 차단합니다.

상태 표시줄 오른쪽에 앱 프로세스와 WebView2 프로세스(브라우저/렌더러/GPU/유틸리티)의
**Private Bytes 합계**를 5초마다 표시합니다. 측정 방식은 [ARCHITECTURE.md](docs/ARCHITECTURE.md#메모리-측정)를 참고하세요.

## 데이터 위치

| 항목 | 경로 |
|---|---|
| WebView2 User Data Folder (쿠키, 캐시, 저장소) | `%LOCALAPPDATA%\NOAHSOFT\Browser\Profiles\Default\WebView2` |
| 로그 | `%LOCALAPPDATA%\NOAHSOFT\Browser\logs\noah-browser.log` (5MB 초과 시 `.old` 로 교체) |

오래 쓰지 않은 백그라운드 탭은 자동으로 절전(기본 5분, 탭 라벨 `‖`)되고, 더 지나면 언로드(기본 30분, 탭 라벨 `○`)됩니다.
언로드된 탭을 다시 선택하면 저장된 URL 을 새로 불러옵니다 (스크롤 위치, 폼 입력, 뒤로/앞으로 기록은 복원되지 않음).
소리를 재생 중인 탭은 대상에서 빠지고, 값을 바꾼 폼이 있거나 다운로드가 진행 중인 탭은 절전만 하고 언로드하지 않습니다
(iframe 안의 폼과 `contenteditable` 편집기는 감지하지 못합니다). 환경 변수 `NOAH_SUSPEND_SECS`, `NOAH_UNLOAD_SECS` (초, `0` 이면 끔)로 시간을 바꿀 수 있습니다.

로그 수준은 환경 변수 `NOAH_LOG=error|warn|info|debug|trace` (기본 `info`)로 바꿀 수 있습니다.
`trace` 에서는 5초마다 프로세스 종류별 메모리 상세가 기록됩니다.
