//! Windows 진입점: COM 초기화, 메인 창, 메시지 루프, 이벤트 큐.
//!
//! ## 재진입 설계
//! WebView2 콜백과 일부 Win32 메시지는 앱 상태를 빌린 상태에서 동기적으로 다시 들어올 수 있다.
//! 그래서 모든 엔진 콜백은 앱 상태를 직접 건드리지 않고 [`post_event`] 로 큐에 넣은 뒤
//! `WM_APP_WAKE` 를 게시한다. 창 프로시저가 앱 상태를 빌릴 수 없으면(재진입) 메시지를
//! 다시 게시하거나(`WM_APP_*`) 기본 처리로 넘긴다. 모달 대화상자는 앱 상태를 빌리지 않은
//! 상태에서만 띄운다 ([`app::App::take_dialog`]).

mod app;
mod mcp_bridge;
mod theme;
mod ui;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;

use noah_core::address;
use noah_core::input::{vk, KeyChord};
use noah_core::profile;
use noah_core::TabId;
use noah_webview2::{EngineError, EngineEvent, Environment, WebViewTab};
use windows::core::{w, Result as WinResult, HSTRING};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetSysColorBrush, UpdateWindow, COLOR_BTNFACE};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, ICC_BAR_CLASSES, ICC_STANDARD_CLASSES, ICC_TAB_CLASSES,
    INITCOMMONCONTROLSEX,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, IsChild, LoadCursorW,
    LoadIconW, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassExW, ShowWindow,
    TranslateMessage, CW_USEDEFAULT, IDC_ARROW, IDI_APPLICATION, MB_ICONERROR, MB_OK, MSG,
    SW_SHOWDEFAULT, WM_APP, WM_DESTROY, WM_KEYDOWN, WM_SYSKEYDOWN, WNDCLASSEXW, WS_CLIPCHILDREN,
    WS_OVERLAPPEDWINDOW,
};

use crate::commands::{command_for_chord, Command};

pub const APP_NAME: &str = "NOAHSOFT Browser";
const WINDOW_CLASS: windows::core::PCWSTR = w!("NoahsoftBrowserFrame");

/// 이벤트 큐를 처리하라는 신호.
pub const WM_APP_WAKE: u32 = WM_APP + 1;
/// 재진입으로 미뤄진 레이아웃 재계산.
pub const WM_APP_RELAYOUT: u32 = WM_APP + 2;
/// MCP 스레드가 도구 호출을 채널에 넣었다는 신호.
pub const WM_APP_MCP: u32 = WM_APP + 3;
/// Windows 테마(앱 모드, 고대비) 설정이 바뀌었으니 다시 확인하라는 신호.
pub const WM_APP_THEME: u32 = WM_APP + 4;

/// UI 스레드로 전달되는 비동기 이벤트.
pub enum AppEvent {
    EnvironmentReady(Result<Environment, EngineError>),
    /// WebView 생성 완료. 두 번째 값은 요청할 때의 엔진 세대 (`App::engine_generation`).
    EngineReady(TabId, u64, Result<WebViewTab, EngineError>),
    /// 엔진 이벤트. 두 번째 값은 그 WebView 를 만든 엔진 세대로, 브라우저 프로세스가 죽은 뒤
    /// 이전 세대의 WebView 가 늦게 보낸 이벤트를 걸러 내는 데 쓴다.
    Engine(TabId, u64, EngineEvent),
    /// `TrySuspend` 완료. `Ok(false)` 는 Runtime 이 절전을 거부했음을 뜻한다.
    SuspendDone(TabId, Result<bool, EngineError>),
    /// 폼 입력 검사 완료. 두 번째 값은 검사 후 전환하려던 상태, 결과는 스크립트의 JSON 값.
    FormCheckDone(TabId, noah_core::TabState, Result<String, EngineError>),
    /// MCP 호출이 요청한 스크립트 또는 CDP 호출의 결과. 첫 값은 대기 번호.
    McpScript(u64, Result<String, EngineError>),
    Command(Command),
}

thread_local! {
    static APP: RefCell<Option<app::App>> = const { RefCell::new(None) };
    static QUEUE: RefCell<VecDeque<AppEvent>> = const { RefCell::new(VecDeque::new()) };
    static MAIN_HWND: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static ADDRESS_HWND: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static WAKE_PENDING: Cell<bool> = const { Cell::new(false) };
}

/// UI 스레드 이벤트 큐에 넣고 메인 창을 깨운다. 콜백 안에서 호출해도 안전하다.
pub fn post_event(event: AppEvent) {
    let queued = QUEUE.with(|q| match q.try_borrow_mut() {
        Ok(mut q) => {
            q.push_back(event);
            true
        }
        Err(_) => false,
    });
    if !queued {
        // 큐는 짧게만 빌리므로 사실상 발생하지 않지만, 패닉 대신 기록한다.
        tracing::error!("이벤트 큐를 사용할 수 없어 이벤트를 버렸습니다");
        return;
    }
    if !WAKE_PENDING.get() {
        let hwnd = MAIN_HWND.get();
        // SAFETY: 메인 창 핸들 또는 null. 실패해도 다음 이벤트 때 다시 시도한다.
        if !hwnd.is_invalid()
            && unsafe { PostMessageW(Some(hwnd), WM_APP_WAKE, WPARAM(0), LPARAM(0)) }.is_ok()
        {
            WAKE_PENDING.set(true);
        }
    }
}

fn pop_event() -> Option<AppEvent> {
    QUEUE.with(|q| q.try_borrow_mut().ok().and_then(|mut q| q.pop_front()))
}

/// 프로그램 진입점. 종료 코드를 반환한다.
pub fn run() -> i32 {
    let local_app_data = local_app_data_dir();
    let log_dir = local_app_data
        .as_deref()
        .and_then(|b| profile::log_dir(b).ok());
    let log_path = crate::logging::init(log_dir.as_deref());
    crate::logging::install_panic_hook();
    tracing::info!(
        "{APP_NAME} {} 시작 (로그: {})",
        env!("CARGO_PKG_VERSION"),
        log_path
            .as_ref()
            .map_or("stderr".into(), |p| p.display().to_string())
    );

    match run_inner(local_app_data) {
        Ok(()) => {
            tracing::info!("정상 종료");
            0
        }
        Err(StartupError::RuntimeMissing) => {
            tracing::error!("시작 실패: WebView2 Runtime 없음");
            offer_runtime_install();
            1
        }
        Err(StartupError::Failed(message)) => {
            tracing::error!("시작 실패: {message}");
            show_error(None, &message);
            1
        }
    }
}

/// 시작 실패 이유.
enum StartupError {
    /// WebView2 Runtime 이 없다: 설치 안내로 연결한다.
    RuntimeMissing,
    Failed(String),
}

impl From<String> for StartupError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl From<&str> for StartupError {
    fn from(message: &str) -> Self {
        Self::Failed(message.to_owned())
    }
}

/// WebView2 Runtime 공식 배포 페이지.
const WEBVIEW2_DOWNLOAD_PAGE: &str = "https://developer.microsoft.com/microsoft-edge/webview2/";

/// Runtime 이 없을 때: 설치 페이지를 열지 묻는다.
fn offer_runtime_install() {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::{IDYES, MB_YESNO, SW_SHOWNORMAL};
    let message = format!(
        "{APP_NAME} 를 실행하려면 Microsoft Edge WebView2 Runtime 이 필요합니다.\n\n\
         지금 Microsoft 의 설치 페이지를 열까요?\n\
         (설치 프로그램 noah-browser-setup.exe 로 설치하면 Runtime 도 함께 설치됩니다.)"
    );
    // SAFETY: 모달 메시지 상자와 기본 브라우저로 URL 열기. 문자열은 호출 동안 유효하다.
    unsafe {
        let answer = MessageBoxW(
            None,
            &HSTRING::from(message),
            &HSTRING::from(APP_NAME),
            MB_YESNO | MB_ICONERROR,
        );
        if answer == IDYES {
            ShellExecuteW(
                None,
                w!("open"),
                &HSTRING::from(WEBVIEW2_DOWNLOAD_PAGE),
                windows::core::PCWSTR::null(),
                windows::core::PCWSTR::null(),
                SW_SHOWNORMAL,
            );
        }
    }
}

fn run_inner(local_app_data: Option<PathBuf>) -> Result<(), StartupError> {
    // SAFETY: UI 스레드에서 한 번 STA 로 초기화하고, 종료 시 모든 COM 객체를 해제한 뒤 해제한다.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .map_err(|e| format!("COM 초기화 실패: {e}"))?;
    let result = run_ui(local_app_data);
    // 남은 COM 객체(대기 중 이벤트의 WebView 등)를 CoUninitialize 전에 해제한다.
    let app = APP.with(|a| a.borrow_mut().take());
    drop(app); // 빌림을 끝낸 뒤 해제한다
    QUEUE.with(|q| q.borrow_mut().clear());
    // SAFETY: 위에서 성공한 CoInitializeEx 와 짝을 이룬다.
    unsafe { CoUninitialize() };
    result
}

fn run_ui(local_app_data: Option<PathBuf>) -> Result<(), StartupError> {
    // 실패해도 치명적이지 않다 (이미 매니페스트 등으로 설정된 경우 ACCESS_DENIED).
    // SAFETY: 프로세스 시작 시 창 생성 전에 한 번 호출한다.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };

    let icc = INITCOMMONCONTROLSEX {
        dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_TAB_CLASSES | ICC_BAR_CLASSES | ICC_STANDARD_CLASSES,
    };
    // SAFETY: 올바르게 초기화된 구조체 포인터.
    if !unsafe { InitCommonControlsEx(&icc) }.as_bool() {
        tracing::warn!("InitCommonControlsEx 실패");
    }

    match noah_webview2::runtime_version() {
        Ok(v) => tracing::info!("WebView2 Runtime {v}"),
        Err(EngineError::RuntimeNotFound) => return Err(StartupError::RuntimeMissing),
        Err(e) => return Err(e.to_string().into()),
    }

    let base = local_app_data.ok_or("LocalAppData 경로를 확인할 수 없습니다")?;
    let user_data_folder = profile::webview2_user_data_dir(&base, profile::DEFAULT_PROFILE)
        .map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&user_data_folder).map_err(|e| {
        format!(
            "프로필 폴더를 만들 수 없습니다 ({}): {e}",
            user_data_folder.display()
        )
    })?;
    tracing::info!("User Data Folder: {}", user_data_folder.display());
    // 세션 복구: 기본으로 켜져 있고 NOAH_RESTORE_SESSION=0 이면 저장도 복원도 하지 않는다.
    let session_file = if session_restore_enabled() {
        profile::session_file(&base, profile::DEFAULT_PROFILE).ok()
    } else {
        tracing::info!("세션 복구 꺼짐 (NOAH_RESTORE_SESSION=0)");
        None
    };

    let hwnd = create_main_window().map_err(|e| format!("창을 만들 수 없습니다: {e}"))?;
    MAIN_HWND.set(hwnd);

    let app = app::App::new(hwnd, user_data_folder, session_file)
        .map_err(|e| format!("UI 초기화 실패: {e}"))?;
    ADDRESS_HWND.set(app.address_hwnd());
    APP.with(|a| *a.borrow_mut() = Some(app));

    // 옵션이 아닌 첫 인자를 시작 URL 로 사용한다 (주소창 입력과 같은 검증을 거친다).
    let args = Args::parse(std::env::args().skip(1));
    let start_url =
        args.start.and_then(
            |arg| match address::resolve(&arg, address::DEFAULT_SEARCH_TEMPLATE) {
                Ok(url) => Some(url),
                Err(e) => {
                    tracing::warn!("명령줄 URL 무시: {e}");
                    None
                }
            },
        );

    with_app(|app| app.start(start_url));
    if args.mcp {
        let config = noah_mcp::Config {
            allow_evaluate: args.mcp_allow_evaluate,
            read_only: args.mcp_read_only,
        };
        match mcp_bridge::start(hwnd, config) {
            Ok(calls) => {
                with_app(|app| app.enable_mcp(calls, config));
            }
            Err(e) => tracing::error!("MCP 서버 스레드를 시작할 수 없습니다: {e}"),
        }
    }
    // SAFETY: 유효한 창 핸들.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWDEFAULT);
        let _ = UpdateWindow(hwnd);
    }
    flush_dialog();

    Ok(message_loop()?)
}

/// 세션 복구 사용 여부. 환경 변수 `NOAH_RESTORE_SESSION=0` 이면 끈다 (테스트, 키오스크 등).
fn session_restore_enabled() -> bool {
    std::env::var("NOAH_RESTORE_SESSION").map_or(true, |v| v.trim() != "0")
}

/// 명령줄 인자.
#[derive(Debug, Default, PartialEq, Eq)]
struct Args {
    start: Option<String>,
    /// `--mcp`: 표준 입출력으로 MCP 서버를 연다. 이 옵션을 준 사람(MCP 클라이언트 설정을 쓴 사용자)이
    /// AI 제어를 허용한 것으로 본다. 기본은 꺼짐.
    mcp: bool,
    /// `--mcp-allow-evaluate`: 임의 스크립트 실행 도구(`browser_evaluate`)도 허용한다.
    mcp_allow_evaluate: bool,
    /// `--mcp-read-only`: 페이지를 조작하는 도구(`browser_click`, `browser_type`)를 끈다.
    mcp_read_only: bool,
}

impl Args {
    fn parse(args: impl Iterator<Item = String>) -> Self {
        let mut parsed = Self::default();
        for arg in args {
            match arg.as_str() {
                "--mcp" => parsed.mcp = true,
                "--mcp-allow-evaluate" => parsed.mcp_allow_evaluate = true,
                "--mcp-read-only" => parsed.mcp_read_only = true,
                other if other.starts_with("--") => {
                    tracing::warn!("알 수 없는 옵션 무시: {other}");
                }
                _ => {
                    if parsed.start.is_none() {
                        parsed.start = Some(arg);
                    }
                }
            }
        }
        parsed
    }
}

fn create_main_window() -> WinResult<HWND> {
    // SAFETY: 표준 창 클래스 등록과 창 생성. 모든 포인터 인자는 정적 문자열이다.
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: LoadIconW(None, IDI_APPLICATION)?,
            hbrBackground: GetSysColorBrush(COLOR_BTNFACE),
            lpszClassName: WINDOW_CLASS,
            ..Default::default()
        };
        if RegisterClassExW(&class) == 0 {
            return Err(windows::core::Error::from_thread());
        }
        let dpi = GetDpiForSystem();
        CreateWindowExW(
            Default::default(),
            WINDOW_CLASS,
            &HSTRING::from(APP_NAME),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            ui::scale(1280, dpi),
            ui::scale(820, dpi),
            None,
            None,
            Some(instance),
            None,
        )
    }
}

fn message_loop() -> Result<(), String> {
    let mut msg = MSG::default();
    loop {
        // SAFETY: 표준 메시지 루프.
        let r = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        match r.0 {
            -1 => {
                return Err(format!(
                    "메시지 루프 오류: {}",
                    windows::core::Error::from_thread()
                ))
            }
            0 => return Ok(()),
            _ => {}
        }
        if pre_translate(&msg) {
            continue;
        }
        // SAFETY: GetMessageW 가 채운 메시지.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn key_down(vk: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY) -> bool {
    // SAFETY: 현재 스레드의 키 상태 조회.
    unsafe { GetKeyState(i32::from(vk.0)) < 0 }
}

/// 네이티브 컨트롤에 포커스가 있을 때의 단축키 처리. 처리했으면 `true` (디스패치 생략).
fn pre_translate(msg: &MSG) -> bool {
    if msg.message != WM_KEYDOWN && msg.message != WM_SYSKEYDOWN {
        return false;
    }
    let main = MAIN_HWND.get();
    // SAFETY: IsChild 는 임의의 핸들에 대해 안전하다.
    let own = msg.hwnd == main || unsafe { IsChild(main, msg.hwnd) }.as_bool();
    if !own {
        return false; // 메시지 상자 등 다른 창
    }
    let chord = KeyChord {
        vk: msg.wParam.0 as u32,
        ctrl: key_down(VK_CONTROL),
        shift: key_down(VK_SHIFT),
        // WM_SYSKEYDOWN 은 포커스 창이 없을 때 Alt 없이도 전달되므로 메시지 종류로 Alt 를 판단하지 않는다.
        alt: key_down(VK_MENU),
    };
    if msg.hwnd == ADDRESS_HWND.get() && !chord.ctrl && !chord.alt {
        // Enter/Esc 는 주소창에서만 의미가 있다. TranslateMessage 를 건너뛰어 경고음(WM_CHAR)도 막는다.
        let cmd = match chord.vk {
            vk::RETURN => Some(Command::NavigateAddress),
            vk::ESCAPE => Some(Command::CancelAddressEdit),
            _ => None,
        };
        if let Some(cmd) = cmd {
            post_event(AppEvent::Command(cmd));
            return true;
        }
    }
    if let Some(cmd) = command_for_chord(chord) {
        post_event(AppEvent::Command(cmd));
        return true;
    }
    false
}

/// 앱 상태를 빌려 `f` 를 실행한다. 이미 빌린 상태(재진입)면 `None`.
fn with_app<R>(f: impl FnOnce(&mut app::App) -> R) -> Option<R> {
    APP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut guard) => guard.as_mut().map(f),
        Err(_) => None,
    })
}

/// 앱 상태를 빌리지 않은 상태에서 대기 중인 대화상자를 띄운다.
fn flush_dialog() {
    while let Some(Some((message, quit))) = with_app(|app| app.take_dialog()) {
        show_error(Some(MAIN_HWND.get()), &message);
        if quit {
            // SAFETY: 메인 창 핸들. 창이 닫히며 WM_DESTROY 에서 정리된다.
            unsafe {
                let _ = PostMessageW(
                    Some(MAIN_HWND.get()),
                    windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }
}

extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_DESTROY {
        if hwnd == MAIN_HWND.get() {
            // 앱 상태를 꺼낸 뒤 빌림 밖에서 해제한다 (탭/WebView/환경 순으로 정리).
            let app = APP.with(|a| a.try_borrow_mut().ok().and_then(|mut a| a.take()));
            if app.is_none() {
                tracing::warn!("WM_DESTROY 시점에 앱 상태를 가져올 수 없습니다");
            }
            drop(app);
            QUEUE.with(|q| {
                if let Ok(mut q) = q.try_borrow_mut() {
                    q.clear();
                }
            });
            MAIN_HWND.set(HWND(std::ptr::null_mut()));
            // SAFETY: UI 스레드의 메시지 루프를 종료한다.
            unsafe { PostQuitMessage(0) };
        }
        return LRESULT(0);
    }

    if msg == WM_APP_WAKE {
        WAKE_PENDING.set(false);
        let reentered = APP.with(|cell| match cell.try_borrow_mut() {
            Ok(mut guard) => {
                if let Some(app) = guard.as_mut() {
                    while let Some(event) = pop_event() {
                        app.handle_event(event);
                    }
                }
                false
            }
            Err(_) => true,
        });
        if reentered {
            // 앱 상태를 빌린 상태에서 재진입한 경우에만 나중에 다시 처리한다.
            post_event_wake_retry(hwnd);
        }
        flush_dialog();
        return LRESULT(0);
    }

    // 테마 색 칠하기는 앱 상태를 빌리지 않는다 (재진입 중에도 밝은 기본 배경이 비치지 않게).
    if let Some(r) = theme::handle_main_message(hwnd, msg, wparam) {
        return r;
    }
    if theme::is_change_notification(msg, lparam) {
        // lParam 문자열은 이 호출 동안만 유효하므로 여기서 판별하고, 적용은 나중에 한다.
        // SAFETY: 유효한 창 핸들.
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_APP_THEME, WPARAM(0), LPARAM(0));
        }
    }

    let result = APP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut guard) => match guard.as_mut() {
            Some(app) => app.handle_message(msg, wparam, lparam),
            None => None,
        },
        Err(_) => {
            // 재진입: 레이아웃 관련 메시지는 나중에 다시 처리하도록 게시한다.
            if msg == WM_APP_MCP || msg == WM_APP_THEME {
                // SAFETY: 유효한 창 핸들.
                unsafe {
                    let _ = PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0));
                }
            }
            if msg == windows::Win32::UI::WindowsAndMessaging::WM_SIZE || msg == WM_APP_RELAYOUT {
                // SAFETY: 유효한 창 핸들.
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_APP_RELAYOUT, WPARAM(0), LPARAM(0));
                }
            }
            None
        }
    });
    flush_dialog();
    match result {
        Some(r) => r,
        // SAFETY: 처리하지 않은 메시지의 기본 처리.
        None => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn post_event_wake_retry(hwnd: HWND) {
    // SAFETY: 유효한 창 핸들.
    if unsafe { PostMessageW(Some(hwnd), WM_APP_WAKE, WPARAM(0), LPARAM(0)) }.is_ok() {
        WAKE_PENDING.set(true);
    }
}

fn show_error(owner: Option<HWND>, message: &str) {
    // SAFETY: 모달 메시지 상자. 앱 상태를 빌리지 않은 상태에서만 호출한다.
    unsafe {
        MessageBoxW(
            owner,
            &HSTRING::from(message),
            &HSTRING::from(APP_NAME),
            MB_OK | MB_ICONERROR,
        );
    }
}

/// `%LOCALAPPDATA%` 경로. Known Folder API 를 우선 사용하고, 실패하면 환경 변수를 쓴다.
fn local_app_data_dir() -> Option<PathBuf> {
    // SAFETY: 성공 시 CoTaskMem 문자열을 반환하며, 복사 후 CoTaskMemFree 로 해제한다.
    let known = unsafe {
        SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None)
            .ok()
            .map(|p| {
                let s = p.to_string().ok();
                CoTaskMemFree(Some(p.0 as *const _));
                s
            })
    }
    .flatten();
    known
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
        .filter(|p| p.is_absolute())
}
