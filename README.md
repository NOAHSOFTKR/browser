# NOAHSOFT Browser

Rust 로 작성한 저메모리 Windows 브라우저입니다. 사람이 직접 쓰는 일반 브라우저이면서,
이후 단계에서 AI 에이전트가 MCP(Model Context Protocol)로 **같은 탭, 같은 WebView2 인스턴스**를
제어할 수 있도록 설계합니다.

- 웹 엔진: Microsoft Edge WebView2 (`webview2-com` 0.39 + `windows` 0.62)
- UI: Win32 네이티브 컨트롤 (UI 를 그리기 위한 별도 WebView 없음)
- 대상: Windows 10/11, Windows Server (WebView2 Runtime 필요)

> 현재 상태: **Phase 3 진행 중 (MCP 로 탭 제어 가능)**, Phase 2 일부 항목 남음. 메모리 절감 수치는 아직 측정하지 않았습니다.
> 검증 범위는 [docs/ROADMAP.md](docs/ROADMAP.md#phase-1-검증-현황)에 정리되어 있습니다.

## 구성

```
crates/
  noah-mcp/       MCP 서버 (stdio JSON-RPC, 도구 정의). 플랫폼 독립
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

## AI 에이전트 연결 (MCP)

`--mcp` 옵션으로 실행하면 표준 입출력으로 MCP 서버를 엽니다. AI 에이전트는 사용자가 보고 있는 것과
**같은 창, 같은 탭**을 제어합니다. 기본은 꺼져 있고, 켜져 있는 동안 창 제목에 `[AI 제어 연결]` 이 붙습니다.

MCP 클라이언트 설정 예 (Claude Code 의 `.mcp.json`):

```json
{
  "mcpServers": {
    "noah-browser": {
      "command": "C:\path\to\noah-browser.exe",
      "args": ["--mcp"]
    }
  }
}
```

| 도구 | 동작 |
|---|---|
| `browser_list_tabs` | 탭 목록 (id, URL, 제목, 상태, 로딩 여부) |
| `browser_new_tab` | 새 탭. URL 을 주면 로드 완료까지 기다림. `background` 로 현재 탭 유지 |
| `browser_navigate` | 탭을 URL 로 이동하고 로드 완료까지 기다림 |
| `browser_get_text` | 페이지의 보이는 텍스트 (기본 20,000자까지) |
| `browser_activate_tab` / `browser_close_tab` | 탭 전환 / 닫기 |
| `browser_suspend_tab` / `browser_resume_tab` | 백그라운드 탭 절전 / 재개(언로드된 탭은 다시 불러옴) |
| `browser_list_elements` | 보이는 링크·버튼·입력란 목록과 각 요소의 CSS 선택자 (최대 200개) |
| `browser_click` | CSS 선택자의 요소 또는 x, y 좌표를 실제 마우스 이벤트로 클릭 |
| `browser_type` | 요소(또는 현재 포커스)에 텍스트 입력. `clear` 로 덮어쓰기, `submit` 으로 Enter |
| `browser_screenshot` | 보이는 영역을 JPEG 로 캡처. 이미지 1픽셀 = CSS 1픽셀이라 좌표를 그대로 클릭에 쓸 수 있음 |
| `browser_evaluate` | 페이지에서 JavaScript 실행. **`--mcp-allow-evaluate` 를 함께 줄 때만** 제공 |

안전장치:

- URL 은 주소창과 같은 규칙으로 검증합니다 (`javascript:`, `file:`, `data:` 차단).
- 값을 바꾼 폼이 있거나 다운로드 중인 탭, 마지막 탭은 AI 가 닫을 수 없습니다.
- 모든 도구 호출과 결과(완료/거부/실패)는 로그 파일에 `MCP ...` 로 남습니다. 스크립트 본문과 입력한 텍스트는 길이만 기록합니다.
- `--mcp-read-only` 를 주면 `browser_click`, `browser_type` 을 끕니다 (읽기와 탐색만 허용).
- 클릭·입력·스크린샷은 **앞에 나와 있는 탭**에서만 동작합니다. 숨겨진 탭이나 최소화된 창에서는 WebView2 가 입력을
  버리므로, 성공한 것처럼 응답하지 않고 `browser_activate_tab` 을 먼저 부르라는 오류를 돌려줍니다.
- 응답을 기다리는 호출이 있는 탭은 자동 절전/언로드 대상에서 빠집니다.
- MCP 클라이언트가 연결을 끊어도 브라우저는 계속 실행됩니다.

아직 없는 것: 도구별 사용자 승인 대화상자, 허용 탭·사이트 제한, 사용자 조작 시 AI 작업 일시 중지,
iframe 안의 요소 선택(좌표 클릭은 가능), 드래그·스크롤·개별 키 입력, 전체 페이지 스크린샷.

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
