//! 브라우저 앱 상태와 동작. Core 의 결정(탭 상태/엔진 동작)을 WebView2 어댑터 호출로 옮긴다.

mod mcp;

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use noah_core::address::{self, DEFAULT_SEARCH_TEMPLATE};
use noah_core::memory::MemoryReport;
use noah_core::session::Session;
use noah_core::tabs::InsertPosition;
use noah_core::{EngineAction, TabId, TabManager, TabState, TransitionCause};
use noah_webview2::{
    describe_web_error, own_process_sample, process_sample, Bounds, EngineError, EngineEvent,
    Environment, EnvironmentConfig, ProcessFailure, TabCallbacks, WebViewTab,
};
use windows::core::Result as WinResult;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{EM_SETSEL, NMHDR, TCN_SELCHANGE};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    KillTimer, PostMessageW, SendMessageW, SetTimer, SetWindowPos, BN_CLICKED, SIZE_MINIMIZED,
    SWP_NOACTIVATE, SWP_NOZORDER, WA_INACTIVE, WM_ACTIVATE, WM_CLOSE, WM_COMMAND, WM_DPICHANGED,
    WM_MOVE, WM_NOTIFY, WM_SETFOCUS, WM_SIZE, WM_TIMER,
};

use super::theme;
use super::ui::{self, Controls, Fonts};
use super::{post_event, AppEvent, APP_NAME, WM_APP_MCP, WM_APP_RELAYOUT, WM_APP_THEME};
use crate::commands::{command_for_chord, Command};

const MEMORY_TIMER_ID: usize = 1;
const MEMORY_INTERVAL_MS: u32 = 5_000;
/// 브라우저 프로세스가 죽은 뒤 환경 재생성을 다시 시도하기까지의 간격 (한 번만 울리는 타이머).
const RECOVERY_TIMER_ID: usize = 2;
const RECOVERY_RETRY_MS: u32 = 1_000;
/// 환경 재생성 실패 시 다시 시도할 횟수.
const RECOVERY_MAX_RETRIES: u32 = 3;
/// 이 시간 안에 브라우저 프로세스가 이만큼 죽으면 자동 복구를 멈춘다 (계속 죽는 경우의 무한 반복 방지).
const RESTART_WINDOW: Duration = Duration::from_secs(120);
const RESTART_LIMIT: usize = 3;

/// 사용자가 바꾼 폼 입력이 있는지 검사하는 스크립트. `true`/`false` 를 돌려준다.
/// 페이지에 리스너를 심지 않고, 현재 값과 HTML 에 적힌 기본값을 비교하기만 한다.
/// 한계: 최상위 문서만 본다 (iframe, `contenteditable` 편집기는 감지하지 못함).
/// 스크립트로 값을 채우는 페이지는 입력이 없어도 `true` 가 될 수 있다 (언로드하지 않는 쪽으로 틀림).
const FORM_CHECK_JS: &str = r#"(function () {
  try {
    var els = document.querySelectorAll('input, textarea, select');
    for (var i = 0; i < els.length; i++) {
      var e = els[i];
      if (e.disabled || e.readOnly) continue;
      var type = (e.type || '').toLowerCase();
      if (e.tagName === 'SELECT') {
        var opts = e.options;
        if (e.multiple) {
          for (var j = 0; j < opts.length; j++) {
            if (opts[j].selected !== opts[j].defaultSelected) return true;
          }
        } else {
          var def = 0;
          for (var k = 0; k < opts.length; k++) {
            if (opts[k].defaultSelected) { def = k; break; }
          }
          if (opts.length > 0 && e.selectedIndex !== def) return true;
        }
      } else if (type === 'checkbox' || type === 'radio') {
        if (e.checked !== e.defaultChecked) return true;
      } else if (type === 'file') {
        if (e.files && e.files.length > 0) return true;
      } else if (type === 'hidden' || type === 'submit' || type === 'button' ||
                 type === 'reset' || type === 'image') {
        continue;
      } else if (e.value !== e.defaultValue) {
        return true;
      }
    }
  } catch (_) {}
  return false;
})()"#;

/// 자동 절전/언로드 정책. 설정 화면이 생기기 전까지는 기본값과 환경 변수로만 정한다.
#[derive(Debug, Clone, Copy)]
struct PowerPolicy {
    /// 이 시간 이상 쓰지 않은 백그라운드 탭을 절전한다. `None` 이면 끔.
    suspend_after: Option<Duration>,
    /// 이 시간 이상 쓰지 않은 백그라운드 탭을 언로드한다. `None` 이면 끔.
    unload_after: Option<Duration>,
}

impl PowerPolicy {
    const DEFAULT_SUSPEND_SECS: u64 = 5 * 60;
    const DEFAULT_UNLOAD_SECS: u64 = 30 * 60;

    /// `NOAH_SUSPEND_SECS` / `NOAH_UNLOAD_SECS` (초, 0 이면 끔)로 기본값을 바꿀 수 있다.
    fn from_env() -> Self {
        let read = |name: &str, default: u64| {
            let secs = std::env::var(name)
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or(default);
            (secs > 0).then(|| Duration::from_secs(secs))
        };
        Self {
            suspend_after: read("NOAH_SUSPEND_SECS", Self::DEFAULT_SUSPEND_SECS),
            unload_after: read("NOAH_UNLOAD_SECS", Self::DEFAULT_UNLOAD_SECS),
        }
    }
}

enum EnvState {
    Creating,
    Ready(Environment),
    Failed,
}

enum EngineSlot {
    /// 환경 생성을 기다리는 중.
    WaitingEnvironment,
    /// 컨트롤러 생성 요청을 보냄.
    Creating,
    Ready(WebViewTab),
    /// 언로드됨: 엔진 인스턴스 없음. 탭을 다시 쓰면 새로 만든다.
    Unloaded,
    Failed,
}

/// 탭별 엔진 인스턴스와 표시 상태.
struct EngineEntry {
    slot: EngineSlot,
    loading: bool,
    can_go_back: bool,
    can_go_forward: bool,
    /// 폼 입력 검사 결과를 기다리는 중 (중복 요청 방지).
    form_check_pending: bool,
}

impl EngineEntry {
    fn new(slot: EngineSlot) -> Self {
        Self {
            slot,
            loading: false,
            can_go_back: false,
            can_go_forward: false,
            form_check_pending: false,
        }
    }

    fn webview(&self) -> Option<&WebViewTab> {
        match &self.slot {
            EngineSlot::Ready(w) => Some(w),
            _ => None,
        }
    }
}

pub struct App {
    hwnd: HWND,
    controls: Controls,
    fonts: Fonts,
    dpi: u32,
    minimized: bool,
    content: Bounds,
    tabs: TabManager,
    engines: HashMap<TabId, EngineEntry>,
    env: EnvState,
    user_data_folder: PathBuf,
    search_template: String,
    /// 앱 상태를 빌리지 않은 상태에서 띄울 오류 대화상자 (메시지, 이후 종료 여부).
    pending_dialog: Option<(String, bool)>,
    /// 창이 비활성화될 때 주소창에 포커스가 있었는가 (재활성화 시 복원).
    address_focused_on_deactivate: bool,
    policy: PowerPolicy,
    /// 테마 선택 (`NOAH_THEME`, 기본은 Windows 설정을 따름).
    theme: theme::Preference,
    /// 지금 어두운 테마로 그리는 중인가.
    dark: bool,
    /// 세션 파일. `None` 이면 세션 복구를 쓰지 않는다 (`NOAH_RESTORE_SESSION=0` 또는 경로 오류).
    session_file: Option<PathBuf>,
    /// 마지막으로 저장한 세션 내용. 바뀌었을 때만 다시 쓴다.
    saved_session: Option<String>,
    /// 엔진 세대. 브라우저 프로세스가 죽어 환경을 다시 만들 때마다 1 씩 늘린다.
    engine_generation: u64,
    /// 브라우저 프로세스 종료 후 환경을 다시 만드는 중인가, 그리고 몇 번째 재시도인가.
    recovery: Option<u32>,
    /// 최근 브라우저 프로세스 재시작 시각 (`RESTART_WINDOW` 안의 것만 유지).
    engine_restarts: Vec<Instant>,
    /// 활성 탭의 다음 로드가 끝나면 상태 표시줄에 보여 줄 안내.
    pending_notice: Option<String>,
    /// MCP 가 켜져 있을 때만 `Some` (`--mcp`).
    mcp: Option<mcp::McpState>,
}

impl App {
    pub fn new(
        hwnd: HWND,
        user_data_folder: PathBuf,
        session_file: Option<PathBuf>,
    ) -> WinResult<Self> {
        // SAFETY: 유효한 창 핸들에 대한 DPI 조회와 모듈 핸들 조회.
        let (dpi, instance) = unsafe {
            let dpi = GetDpiForWindow(hwnd);
            let instance: HINSTANCE = GetModuleHandleW(None)?.into();
            (if dpi == 0 { 96 } else { dpi }, instance)
        };
        let fonts = Fonts::new(dpi);
        let controls = Controls::create(hwnd, instance, &fonts.glyphs)?;
        controls.apply_fonts(&fonts);
        theme::install(&controls);
        let theme = theme::Preference::from_env();
        // 창을 보이기 전에 적용해야 밝은 제목 표시줄이 잠깐 비치지 않는다.
        let dark = theme::resolve(theme);
        theme::apply(hwnd, &controls, dark);
        let mut app = Self {
            hwnd,
            controls,
            fonts,
            dpi,
            minimized: false,
            content: Bounds::default(),
            tabs: TabManager::new(),
            engines: HashMap::new(),
            env: EnvState::Creating,
            user_data_folder,
            search_template: DEFAULT_SEARCH_TEMPLATE.to_owned(),
            pending_dialog: None,
            address_focused_on_deactivate: false,
            policy: PowerPolicy::from_env(),
            theme,
            dark,
            session_file,
            saved_session: None,
            engine_generation: 0,
            recovery: None,
            engine_restarts: Vec::new(),
            pending_notice: None,
            mcp: None,
        };
        tracing::info!("자동 절전/언로드 정책: {:?}", app.policy);
        tracing::info!(
            "테마: {:?} → {}",
            app.theme,
            if dark { "어둡게" } else { "밝게" }
        );
        app.relayout();
        Ok(app)
    }

    pub fn address_hwnd(&self) -> HWND {
        self.controls.address
    }

    /// MCP 도구 호출을 받기 시작한다. 창 제목에 표시하여 사용자가 알 수 있게 한다.
    pub fn enable_mcp(
        &mut self,
        calls: std::sync::mpsc::Receiver<super::mcp_bridge::McpCall>,
        config: noah_mcp::Config,
    ) {
        tracing::info!("MCP 사용 ({config:?})");
        self.mcp = Some(mcp::McpState::new(calls, config));
        self.update_window_title();
    }

    pub fn take_dialog(&mut self) -> Option<(String, bool)> {
        self.pending_dialog.take()
    }

    /// WebView2 환경 생성을 시작하고, 지난 세션의 탭을 되살린 뒤 첫 탭을 연다.
    /// `start_url` 이 있으면 (명령줄 URL) 되살린 탭 뒤에 새 탭으로 열어 활성화한다.
    pub fn start(&mut self, start_url: Option<String>) {
        self.create_environment();
        let restored_active = self.restore_session();
        match (start_url, restored_active) {
            (Some(url), _) => {
                self.open_tab(url, InsertPosition::End, true);
            }
            (None, Some(id)) => {
                self.activate(id);
                self.rebuild_tab_strip();
            }
            (None, None) => {
                self.open_tab("about:blank".to_owned(), InsertPosition::End, true);
            }
        }
        // SAFETY: 유효한 창 핸들. 타이머는 Drop 에서 해제한다.
        unsafe { SetTimer(Some(self.hwnd), MEMORY_TIMER_ID, MEMORY_INTERVAL_MS, None) };
        self.update_memory();
    }

    // ── 세션 복구 ──────────────────────────────────────────────────────

    /// 지난 세션의 탭을 엔진 없이(언로드 상태) 추가한다. 선택될 때 저장된 URL 을 불러오므로
    /// 탭이 많아도 시작이 빠르고 메모리를 쓰지 않는다. 되살린 활성 탭을 돌려준다.
    fn restore_session(&mut self) -> Option<TabId> {
        let path = self.session_file.as_ref()?;
        let session = match Session::load(path) {
            Ok(Some(session)) => session,
            Ok(None) => return None,
            Err(e) => {
                tracing::warn!("세션 파일을 읽을 수 없습니다 ({}): {e}", path.display());
                return None;
            }
        };
        let now = Instant::now();
        let mut active = None;
        for (index, tab) in session.tabs.iter().enumerate() {
            let id = self.tabs.restore(tab.url.clone(), tab.title.clone(), now);
            self.engines
                .insert(id, EngineEntry::new(EngineSlot::Unloaded));
            if session.active == Some(index) {
                active = Some(id);
            }
        }
        if !session.is_empty() {
            tracing::info!(
                "세션 복원: 탭 {}개 (활성 탭 위치 {:?})",
                session.tabs.len(),
                session.active
            );
        }
        active
    }

    /// 열린 탭 목록을 세션 파일에 쓴다. 내용이 그대로면 쓰지 않는다.
    /// 주기적으로(메모리 타이머) 그리고 종료할 때 호출한다.
    fn save_session(&mut self) {
        let Some(path) = &self.session_file else {
            return;
        };
        let active_index = self.tabs.active_id().and_then(|id| self.tabs.index_of(id));
        let session =
            Session::capture(self.tabs.iter().map(|t| (t.url(), t.title())), active_index);
        let text = session.to_text();
        if self.saved_session.as_deref() == Some(text.as_str()) {
            return;
        }
        match session.save(path) {
            Ok(()) => tracing::debug!("세션 저장: 탭 {}개", session.tabs.len()),
            // 같은 내용으로 계속 실패하며 로그가 쌓이지 않게, 실패해도 저장한 것으로 기록한다.
            Err(e) => tracing::warn!("세션 저장 실패 ({}): {e}", path.display()),
        }
        self.saved_session = Some(text);
    }

    /// WebView2 환경 생성을 요청한다. 결과는 `AppEvent::EnvironmentReady` 로 온다.
    fn create_environment(&mut self) {
        self.env = EnvState::Creating;
        let config = EnvironmentConfig {
            user_data_folder: self.user_data_folder.clone(),
            additional_browser_arguments: None,
        };
        if let Err(e) = Environment::create_async(&config, |result| {
            post_event(AppEvent::EnvironmentReady(result));
        }) {
            self.on_environment_failed(e);
        }
    }

    fn on_environment_ready(&mut self, env: Environment) {
        tracing::info!("WebView2 환경 준비 완료");
        self.env = EnvState::Ready(env);
        if self.recovery.take().is_some() {
            tracing::info!("브라우저 엔진 복구 완료 (세대 {})", self.engine_generation);
            // 곧 이어지는 페이지 로드가 상태 표시줄을 지우므로, 로드가 끝난 뒤 보여 준다.
            self.pending_notice = Some(
                "브라우저 엔진이 종료되어 다시 시작했습니다. 다른 탭은 선택할 때 다시 불러옵니다."
                    .to_owned(),
            );
        }
        let waiting: Vec<TabId> = self
            .tabs
            .ids()
            .into_iter()
            .filter(|id| {
                self.engines
                    .get(id)
                    .is_some_and(|e| matches!(e.slot, EngineSlot::WaitingEnvironment))
            })
            .collect();
        for id in waiting {
            self.spawn_engine(id);
        }
    }

    fn on_environment_failed(&mut self, e: EngineError) {
        match self.recovery {
            // 복구 중이면 이전 브라우저 프로세스가 프로필 폴더를 아직 놓지 않았을 수 있으므로 잠시 뒤 다시 시도한다.
            Some(attempt) if attempt < RECOVERY_MAX_RETRIES => {
                self.recovery = Some(attempt + 1);
                tracing::warn!(
                    "WebView2 환경 재생성 실패 ({e}), {RECOVERY_RETRY_MS}ms 뒤 다시 시도 ({}/{RECOVERY_MAX_RETRIES})",
                    attempt + 1
                );
                // SAFETY: 유효한 창 핸들. WM_TIMER 에서 해제한다.
                unsafe { SetTimer(Some(self.hwnd), RECOVERY_TIMER_ID, RECOVERY_RETRY_MS, None) };
            }
            _ => {
                self.recovery = None;
                self.fail_environment(e);
            }
        }
    }

    /// WebView2 브라우저 프로세스가 끝났다: 이 환경의 모든 WebView 가 더는 동작하지 않는다.
    /// 환경을 다시 만들고 활성 탭만 다시 불러온다. 백그라운드 탭은 언로드 상태로 두어 선택할 때 불러온다.
    /// 모든 탭이 같은 사건을 각각 알리므로, 이미 복구 중이면 무시한다.
    fn on_browser_process_exited(&mut self) {
        if !matches!(self.env, EnvState::Ready(_)) {
            return;
        }
        let now = Instant::now();
        self.engine_restarts
            .retain(|t| now.saturating_duration_since(*t) < RESTART_WINDOW);
        let give_up = self.engine_restarts.len() >= RESTART_LIMIT;
        self.engine_restarts.push(now);
        // 이전 세대의 WebView 가 늦게 보내는 이벤트와 생성 완료는 버린다.
        self.engine_generation += 1;
        let active = self.tabs.engines_lost();
        self.mcp_on_engines_lost();
        // 죽은 WebView 를 해제한다 (핸들러 해제/Close 가 실패해도 기록만 한다).
        for (&id, entry) in self.engines.iter_mut() {
            let slot = if give_up {
                EngineSlot::Failed
            } else if Some(id) == active {
                EngineSlot::WaitingEnvironment
            } else {
                EngineSlot::Unloaded
            };
            *entry = EngineEntry::new(slot);
        }
        if give_up {
            tracing::error!(
                "WebView2 브라우저 프로세스가 {}초 안에 {}번 넘게 종료되어 자동 복구를 멈춥니다",
                RESTART_WINDOW.as_secs(),
                RESTART_LIMIT
            );
            self.env = EnvState::Failed;
            self.set_status(
                "브라우저 엔진이 계속 종료되어 자동 복구를 멈췄습니다. 프로그램을 다시 시작해 주세요.",
            );
        } else {
            tracing::warn!(
                "WebView2 브라우저 프로세스 종료: 환경을 다시 만듭니다 (세대 {}, 활성 탭 {active:?})",
                self.engine_generation
            );
            self.recovery = Some(0);
            self.env = EnvState::Creating; // 이전 환경을 해제한다
            self.create_environment();
            self.set_status("브라우저 엔진이 종료되어 다시 시작하는 중…");
        }
        self.rebuild_tab_strip();
        self.update_toolbar();
    }

    fn fail_environment(&mut self, e: EngineError) {
        tracing::error!("WebView2 환경 생성 실패: {e}");
        self.env = EnvState::Failed;
        for entry in self.engines.values_mut() {
            if matches!(
                entry.slot,
                EngineSlot::WaitingEnvironment | EngineSlot::Creating
            ) {
                entry.slot = EngineSlot::Failed;
            }
        }
        self.pending_dialog = Some((format!("WebView2 를 초기화할 수 없습니다.\n\n{e}"), true));
    }

    // ── 이벤트 ─────────────────────────────────────────────────────────

    pub fn handle_event(&mut self, event: AppEvent) {
        match event {
            AppEvent::EnvironmentReady(Ok(env)) => self.on_environment_ready(env),
            AppEvent::EnvironmentReady(Err(e)) => self.on_environment_failed(e),
            AppEvent::EngineReady(id, generation, result) => {
                if generation == self.engine_generation {
                    self.on_engine_ready(id, result);
                } else {
                    // 죽은 환경에서 만든 WebView: 여기서 drop 된다.
                    tracing::debug!("{id} 이전 엔진 세대({generation})의 WebView 를 버립니다");
                }
            }
            AppEvent::Engine(id, generation, event) => {
                if generation == self.engine_generation {
                    self.on_engine_event(id, event);
                } else {
                    tracing::trace!("{id} 이전 엔진 세대({generation})의 이벤트 무시: {event:?}");
                }
            }
            AppEvent::SuspendDone(id, result) => self.on_suspend_done(id, result),
            AppEvent::FormCheckDone(id, target, result) => {
                self.on_form_check_done(id, target, result);
            }
            AppEvent::McpScript(seq, result) => self.mcp_on_script(seq, result),
            AppEvent::Command(cmd) => self.execute(cmd),
        }
    }

    pub fn handle_message(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_SIZE => {
                let minimized = wparam.0 as u32 == SIZE_MINIMIZED;
                if minimized != self.minimized {
                    self.minimized = minimized;
                    if let Some(id) = self.tabs.active_id() {
                        self.sync_engine(id);
                    }
                }
                if !minimized {
                    self.relayout();
                }
                Some(LRESULT(0))
            }
            WM_APP_RELAYOUT => {
                self.relayout();
                Some(LRESULT(0))
            }
            WM_MOVE => {
                if let Some(w) = self.active_webview() {
                    let _ = w.notify_parent_window_position_changed();
                }
                None
            }
            WM_ACTIVATE => {
                // 비활성화 직전 주소창에 포커스가 있었는지 기억해 두었다가 복원한다.
                if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                    self.address_focused_on_deactivate = self.address_has_focus();
                }
                None
            }
            WM_SETFOCUS => {
                if self.address_focused_on_deactivate {
                    self.address_focused_on_deactivate = false;
                    self.focus_address();
                } else {
                    self.focus_content_or_address();
                }
                Some(LRESULT(0))
            }
            WM_DPICHANGED => {
                self.on_dpi_changed(wparam, lparam);
                Some(LRESULT(0))
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xFFFF) as u16;
                let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
                if lparam.0 != 0 && code == BN_CLICKED {
                    let cmd = match id {
                        ui::ID_BACK => Some(Command::Back),
                        ui::ID_FORWARD => Some(Command::Forward),
                        ui::ID_RELOAD => Some(Command::ReloadOrStop),
                        ui::ID_NEW_TAB => Some(Command::NewTab),
                        ui::ID_CLOSE_TAB => Some(Command::CloseTab),
                        _ => None,
                    };
                    if let Some(cmd) = cmd {
                        self.execute(cmd);
                        // 버튼이 포커스를 가진 채 비활성화되면 키보드 포커스가 사라지므로 되돌린다.
                        if cmd != Command::NewTab {
                            self.focus_content_or_address();
                        }
                        return Some(LRESULT(0));
                    }
                }
                None
            }
            WM_NOTIFY => {
                if lparam.0 == 0 {
                    return None;
                }
                // SAFETY: WM_NOTIFY 의 lParam 은 NMHDR 로 시작하는 구조체를 가리킨다.
                let header = unsafe { &*(lparam.0 as *const NMHDR) };
                if header.hwndFrom == self.controls.tab_strip && header.code == TCN_SELCHANGE {
                    if let Some(id) = self
                        .controls
                        .tab_strip_selected()
                        .and_then(|i| self.tabs.id_at(i))
                    {
                        self.activate(id);
                    }
                    return Some(LRESULT(0));
                }
                None
            }
            WM_APP_MCP => {
                self.drain_mcp();
                Some(LRESULT(0))
            }
            WM_APP_THEME => {
                self.refresh_theme();
                Some(LRESULT(0))
            }
            WM_TIMER if wparam.0 == RECOVERY_TIMER_ID => {
                // SAFETY: on_environment_failed() 에서 설정한 한 번짜리 타이머.
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), RECOVERY_TIMER_ID);
                }
                if self.recovery.is_some() {
                    self.create_environment();
                }
                Some(LRESULT(0))
            }
            WM_TIMER if wparam.0 == MEMORY_TIMER_ID => {
                self.run_power_policy();
                self.save_session();
                // 깨우는 메시지를 놓친 경우의 보완과 시간 초과 정리.
                self.drain_mcp();
                if !self.minimized {
                    self.update_memory();
                }
                Some(LRESULT(0))
            }
            _ => None,
        }
    }

    /// Windows 테마 설정이 바뀌었을 때 다시 확인하고, 달라졌으면 적용한다.
    fn refresh_theme(&mut self) {
        let dark = theme::resolve(self.theme);
        if dark != self.dark {
            self.dark = dark;
            theme::apply(self.hwnd, &self.controls, dark);
            tracing::info!("테마 변경: {}", if dark { "어둡게" } else { "밝게" });
        }
    }

    fn on_dpi_changed(&mut self, wparam: WPARAM, lparam: LPARAM) {
        let dpi = (wparam.0 & 0xFFFF) as u32;
        if dpi == 0 {
            return;
        }
        self.dpi = dpi;
        let fonts = Fonts::new(dpi);
        self.controls.apply_fonts(&fonts);
        // 컨트롤이 새 폰트를 쓰게 된 뒤에 이전 폰트를 해제한다.
        self.fonts = fonts;
        if lparam.0 != 0 {
            // SAFETY: WM_DPICHANGED 의 lParam 은 권장 창 사각형(RECT)을 가리킨다.
            let r = unsafe { *(lparam.0 as *const RECT) };
            // SetWindowPos 가 보내는 WM_SIZE 는 재진입이므로 WM_APP_RELAYOUT 으로 미뤄진다.
            // SAFETY: 유효한 창 핸들.
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
        self.relayout();
    }

    // ── 탭 ─────────────────────────────────────────────────────────────

    fn open_tab(&mut self, url: String, position: InsertPosition, activate: bool) -> TabId {
        let id = self.tabs.open(url, position, Instant::now());
        let slot = match self.env {
            EnvState::Creating => EngineSlot::WaitingEnvironment,
            EnvState::Ready(_) => EngineSlot::Creating,
            EnvState::Failed => EngineSlot::Failed,
        };
        self.engines.insert(id, EngineEntry::new(slot));
        if matches!(self.env, EnvState::Ready(_)) {
            self.spawn_engine(id);
        }
        tracing::info!("탭 열기 {id} (총 {}개)", self.tabs.len());
        if activate {
            self.activate(id);
        }
        self.rebuild_tab_strip();
        id
    }

    fn spawn_engine(&mut self, id: TabId) {
        let EnvState::Ready(env) = &self.env else {
            return;
        };
        let generation = self.engine_generation;
        let callbacks = TabCallbacks {
            on_event: Rc::new(move |event| post_event(AppEvent::Engine(id, generation, event))),
            on_accelerator: Rc::new(|chord| match command_for_chord(chord) {
                Some(cmd) => {
                    post_event(AppEvent::Command(cmd));
                    true
                }
                None => false,
            }),
        };
        let result = env.create_tab_async(self.hwnd, callbacks, move |result| {
            post_event(AppEvent::EngineReady(id, generation, result));
        });
        let slot = match result {
            Ok(()) => EngineSlot::Creating,
            Err(e) => {
                tracing::error!("{id} WebView 생성 요청 실패: {e}");
                self.set_status(&format!("탭을 만들 수 없습니다: {e}"));
                EngineSlot::Failed
            }
        };
        if let Some(entry) = self.engines.get_mut(&id) {
            entry.slot = slot;
        }
    }

    fn on_engine_ready(&mut self, id: TabId, result: Result<WebViewTab, EngineError>) {
        let Some(entry) = self.engines.get_mut(&id) else {
            // 생성 중에 탭이 닫혔다. 여기서 drop 되며 컨트롤러가 닫힌다.
            tracing::debug!("{id} 닫힌 탭의 WebView 를 해제합니다");
            return;
        };
        let wants_engine = self.tabs.get(id).is_some_and(|t| t.state().has_engine());
        if !wants_engine {
            // 생성 중에 탭이 언로드되었다. 만든 WebView 는 여기서 drop 한다.
            entry.slot = EngineSlot::Unloaded;
            tracing::debug!("{id} 언로드된 탭의 WebView 를 해제합니다");
            return;
        }
        match result {
            Ok(webview) => {
                if self.theme != theme::Preference::System {
                    // 테마를 직접 골랐으면 페이지의 prefers-color-scheme 도 맞춘다 (프로필 단위 설정).
                    if let Err(e) = webview.set_color_scheme(self.theme.color_scheme()) {
                        tracing::debug!("{id} 색 구성 설정 실패: {e}");
                    }
                }
                entry.slot = EngineSlot::Ready(webview);
                self.sync_engine(id);
                let url = self
                    .tabs
                    .get(id)
                    .map(|t| t.url().to_owned())
                    .unwrap_or_default();
                if let Some(w) = self.webview(id) {
                    if let Err(e) = w.navigate(&url) {
                        tracing::warn!("{id} 이동 실패 ({url}): {e}");
                    }
                }
                if self.tabs.active_id() == Some(id) && !self.address_has_focus() {
                    self.focus_content_or_address();
                }
                tracing::info!("{id} WebView 준비 완료");
            }
            Err(e) => {
                entry.slot = EngineSlot::Failed;
                tracing::error!("{id} WebView 생성 실패: {e}");
                self.set_status(&format!(
                    "탭을 만들 수 없습니다: {e} (새로고침으로 다시 시도)"
                ));
            }
        }
    }

    fn on_engine_event(&mut self, id: TabId, event: EngineEvent) {
        if self.tabs.get(id).is_none() {
            return;
        }
        let is_active = self.tabs.active_id() == Some(id);
        match event {
            EngineEvent::TitleChanged => {
                let title = self
                    .webview(id)
                    .and_then(|w| w.title().ok())
                    .unwrap_or_default();
                if let Some(tab) = self.tabs.get_mut(id) {
                    tab.set_title(title);
                }
                self.update_tab_item(id);
                if is_active {
                    self.update_window_title();
                }
            }
            EngineEvent::SourceChanged => {
                if let Some(url) = self.webview(id).and_then(|w| w.source().ok()) {
                    if let Some(tab) = self.tabs.get_mut(id) {
                        tab.set_url(url);
                    }
                }
                // 사용자가 주소창에 입력 중이면 덮어쓰지 않는다.
                if is_active && !self.address_has_focus() {
                    self.update_address_bar();
                }
                self.update_tab_item(id);
            }
            EngineEvent::HistoryChanged => {
                let (back, forward) = self
                    .webview(id)
                    .map_or((false, false), |w| (w.can_go_back(), w.can_go_forward()));
                if let Some(entry) = self.engines.get_mut(&id) {
                    entry.can_go_back = back;
                    entry.can_go_forward = forward;
                }
                if is_active {
                    self.update_toolbar();
                }
            }
            EngineEvent::NavigationStarting => {
                if let Some(entry) = self.engines.get_mut(&id) {
                    entry.loading = true;
                }
                if is_active {
                    self.update_toolbar();
                    self.set_status("불러오는 중…");
                }
            }
            EngineEvent::NavigationCompleted {
                success,
                web_error_status,
            } => {
                if let Some(entry) = self.engines.get_mut(&id) {
                    entry.loading = false;
                }
                if is_active {
                    self.update_toolbar();
                    let message = if success {
                        self.pending_notice.take().unwrap_or_default()
                    } else {
                        describe_web_error(web_error_status)
                            .map(|d| format!("{d} (오류 코드 {web_error_status})"))
                            .unwrap_or_default()
                    };
                    self.set_status(&message);
                }
                if !success {
                    tracing::info!("{id} 내비게이션 실패: 상태 {web_error_status}");
                }
                self.mcp_on_navigation(id, success, web_error_status);
            }
            EngineEvent::NewWindowRequested {
                uri,
                user_initiated,
            } => {
                // 웹페이지가 넘긴 URL 은 신뢰하지 않는다. 사용자 조작 없이 열리는 팝업과
                // http(s)/about:blank 이외의 스킴은 차단한다.
                if !user_initiated {
                    tracing::info!("{id} 사용자 조작 없는 새 창 요청 차단");
                    self.set_status("팝업을 차단했습니다");
                } else if address::is_allowed_navigation(&uri) {
                    self.open_tab(uri, InsertPosition::AfterActive, true);
                } else {
                    tracing::warn!("{id} 허용되지 않은 새 창 URL 차단");
                    self.set_status("보안 정책에 따라 새 창 요청을 차단했습니다");
                }
            }
            EngineEvent::ProcessFailed(ProcessFailure::BrowserExited) => {
                tracing::warn!("{id} WebView2 브라우저 프로세스 종료 알림");
                self.on_browser_process_exited();
            }
            EngineEvent::ProcessFailed(kind) => {
                tracing::warn!("{id} WebView2 프로세스 오류: {kind:?}");
                // 로드 중 프로세스가 죽으면 NavigationCompleted 가 오지 않을 수 있다.
                if !matches!(kind, ProcessFailure::GpuExited | ProcessFailure::Other(_)) {
                    if let Some(entry) = self.engines.get_mut(&id) {
                        entry.loading = false;
                    }
                    if is_active {
                        self.update_toolbar();
                    }
                }
                let message = match kind {
                    // 위에서 복구로 처리한다.
                    ProcessFailure::BrowserExited => "",
                    ProcessFailure::RenderExited | ProcessFailure::FrameRenderExited => {
                        "페이지 프로세스가 종료되었습니다. 새로고침(F5)해 주세요."
                    }
                    ProcessFailure::RenderUnresponsive => "페이지가 응답하지 않습니다.",
                    ProcessFailure::GpuExited | ProcessFailure::Other(_) => "",
                };
                if !message.is_empty() && is_active {
                    self.set_status(message);
                }
            }
            EngineEvent::AudioPlayingChanged(playing) => {
                if let Some(tab) = self.tabs.get_mut(id) {
                    tab.protection_mut().media_playing = playing;
                }
                self.update_tab_item(id);
            }
            EngineEvent::DownloadsChanged(downloading) => {
                if let Some(tab) = self.tabs.get_mut(id) {
                    if tab.protection().downloading != downloading {
                        tab.protection_mut().downloading = downloading;
                        if downloading {
                            tracing::info!("{id} 다운로드 시작: 끝날 때까지 언로드하지 않습니다");
                        } else {
                            tracing::info!("{id} 다운로드 종료");
                        }
                    }
                }
            }
        }
    }

    fn activate(&mut self, id: TabId) {
        match self
            .tabs
            .activate(id, TransitionCause::User, Instant::now())
        {
            Ok(activation) => {
                // 화면에 있는 동안에는 입력 상태가 계속 바뀐다. 다시 숨겨진 뒤 검사한다.
                if let Some(tab) = self.tabs.get_mut(id) {
                    tab.protection_mut().form_input = false;
                }
                if let Some((previous, action)) = activation.previous {
                    self.apply_engine_action(previous, action);
                }
                self.apply_engine_action(id, activation.action);
                self.on_active_changed();
            }
            Err(e) => self.set_status(&e.to_string()),
        }
    }

    fn close_tab(&mut self, id: TabId) {
        if let Err(e) = self.close_tab_as(id, TransitionCause::User) {
            self.set_status(&e);
        }
    }

    /// `cause` 주체의 요청으로 탭을 닫는다. 보호 조건에 걸리면 닫지 않고 사유를 돌려준다.
    fn close_tab_as(&mut self, id: TabId, cause: TransitionCause) -> Result<(), String> {
        let closure = self
            .tabs
            .close(id, cause, Instant::now())
            .map_err(|e| e.to_string())?;
        self.mcp_on_tab_closed(id);
        self.apply_engine_action(id, closure.action);
        // 언로드/생성 중/실패 상태였더라도 항목은 제거한다.
        self.engines.remove(&id);
        tracing::info!("탭 닫기 {id} (남은 탭 {}개)", self.tabs.len());
        if let Some((next, action)) = closure.activated {
            self.apply_engine_action(next, action);
        }
        if self.tabs.is_empty() {
            // 마지막 탭을 닫으면 창을 닫는다 (Chrome/Edge 와 같은 동작).
            // SAFETY: 유효한 창 핸들. 빌림이 끝난 뒤 처리되도록 게시한다.
            unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            return Ok(());
        }
        self.rebuild_tab_strip();
        self.on_active_changed();
        Ok(())
    }

    fn move_active_tab(&mut self, delta: isize) {
        let Some(id) = self.tabs.active_id() else {
            return;
        };
        let Some(index) = self.tabs.index_of(id) else {
            return;
        };
        let Some(target) = index.checked_add_signed(delta) else {
            return;
        };
        if target >= self.tabs.len() {
            return;
        }
        if self.tabs.move_tab(id, target).is_ok() {
            self.rebuild_tab_strip();
        }
    }

    /// Core 가 결정한 엔진 동작을 수행한다.
    fn apply_engine_action(&mut self, id: TabId, action: EngineAction) {
        match action {
            EngineAction::None => {}
            EngineAction::Show | EngineAction::Hide => self.sync_engine(id),
            EngineAction::Destroy => {
                // drop 시 핸들러 해제와 컨트롤러 Close 가 수행된다.
                if let Some(entry) = self.engines.get_mut(&id) {
                    entry.slot = EngineSlot::Failed;
                }
            }
            EngineAction::Suspend => self.suspend_engine(id),
            EngineAction::Resume | EngineAction::ResumeAndShow => {
                if let Some(w) = self.webview(id) {
                    if let Err(e) = w.resume() {
                        tracing::warn!("{id} 재개 실패: {e}");
                    }
                }
                tracing::info!("{id} 절전 해제");
                self.sync_engine(id);
                self.update_tab_item(id);
            }
            EngineAction::Release => {
                // drop 시 핸들러 해제와 컨트롤러 Close 가 수행된다. URL/제목은 Core 의 탭에 남는다.
                if let Some(entry) = self.engines.get_mut(&id) {
                    *entry = EngineEntry::new(EngineSlot::Unloaded);
                }
                tracing::info!("{id} 언로드 (엔진 해제)");
                self.update_tab_item(id);
            }
            EngineAction::Recreate | EngineAction::RecreateAndShow => {
                tracing::info!("{id} 언로드된 탭 복원");
                match self.env {
                    // 준비 완료(`on_engine_ready`) 시 저장된 URL 로 이동하고 상태에 맞게 표시한다.
                    EnvState::Ready(_) => self.spawn_engine(id),
                    EnvState::Creating | EnvState::Failed => {
                        let slot = if matches!(self.env, EnvState::Creating) {
                            EngineSlot::WaitingEnvironment
                        } else {
                            EngineSlot::Failed
                        };
                        if let Some(entry) = self.engines.get_mut(&id) {
                            entry.slot = slot;
                        }
                    }
                }
                self.update_tab_item(id);
            }
        }
    }

    // ── 절전 / 언로드 ──────────────────────────────────────────────────

    /// 숨겨진 WebView 에 `TrySuspend` 를 요청한다. 요청할 수 없으면 탭을 IDLE 로 되돌린다.
    fn suspend_engine(&mut self, id: TabId) {
        let requested = match self.webview(id) {
            Some(w) => w.try_suspend(move |result| post_event(AppEvent::SuspendDone(id, result))),
            None => Err(EngineError::Unsupported("엔진이 준비되지 않은 탭의 절전")),
        };
        if let Err(e) = requested {
            tracing::debug!("{id} 절전 요청 실패: {e}");
            let _ = self.tabs.revert_state(id, TabState::Idle);
        }
    }

    fn on_suspend_done(&mut self, id: TabId, result: Result<bool, EngineError>) {
        let Some(state) = self.tabs.get(id).map(|t| t.state()) else {
            return;
        };
        let suspended = match result {
            Ok(suspended) => suspended,
            Err(e) => {
                tracing::debug!("{id} 절전 실패: {e}");
                false
            }
        };
        if state != TabState::Suspended {
            // 완료를 기다리는 사이 탭이 다시 쓰이기 시작했다. 중지되었다면 풀어 준다.
            if suspended && state.has_engine() {
                if let Some(w) = self.webview(id) {
                    let _ = w.resume();
                }
                self.sync_engine(id);
            }
            return;
        }
        if suspended {
            tracing::info!("{id} 절전");
            self.update_tab_item(id);
        } else {
            tracing::debug!("{id} Runtime 이 절전을 거부했습니다");
            let _ = self.tabs.revert_state(id, TabState::Idle);
        }
    }

    /// 오래 쓰지 않은 백그라운드 탭을 절전/언로드한다. 보호된 탭과 활성 탭은 Core 가 걸러 낸다.
    fn run_power_policy(&mut self) {
        const POLICY: TransitionCause = TransitionCause::Policy;
        let now = Instant::now();
        if let Some(min_idle) = self.policy.unload_after {
            for id in self
                .tabs
                .lru_candidates(TabState::Unloaded, POLICY, min_idle, now)
            {
                if self.is_busy(id) {
                    continue;
                }
                // 실행 중인 페이지는 입력 중인 폼이 있는지 먼저 검사한다. 절전된 탭은 절전 직전의
                // 검사 결과가 그대로 유효하다 (스크립트와 입력이 멈춰 있으므로).
                let idle = self.tabs.get(id).map(|t| t.state()) == Some(TabState::Idle);
                if idle && self.webview(id).is_some() {
                    self.start_form_check(id, TabState::Unloaded);
                    continue;
                }
                self.apply_policy_state(id, TabState::Unloaded);
            }
        }
        if let Some(min_idle) = self.policy.suspend_after {
            for id in self
                .tabs
                .lru_candidates(TabState::Suspended, POLICY, min_idle, now)
            {
                // 절전은 IDLE 탭만 대상이다 (언로드된 탭은 후보에 들어오지 않는다).
                if self.is_busy(id) || self.webview(id).is_none() {
                    continue;
                }
                // 절전하면 스크립트를 실행할 수 없으므로, 그 전에 폼 입력 여부를 기록해 둔다.
                self.start_form_check(id, TabState::Suspended);
            }
        }
    }

    fn apply_policy_state(&mut self, id: TabId, target: TabState) {
        match self
            .tabs
            .set_background_state(id, target, TransitionCause::Policy, Instant::now())
        {
            Ok(action) => self.apply_engine_action(id, action),
            Err(e) => tracing::debug!("{id} {target} 전환 불가: {e}"),
        }
    }

    /// 폼 입력 검사를 요청한다. 결과가 오면 보호 플래그를 갱신한 뒤 `target` 전환을 시도한다.
    fn start_form_check(&mut self, id: TabId, target: TabState) {
        if self.engines.get(&id).is_none_or(|e| e.form_check_pending) {
            return;
        }
        let requested = match self.webview(id) {
            Some(w) => w.execute_script(FORM_CHECK_JS, move |result| {
                post_event(AppEvent::FormCheckDone(id, target, result));
            }),
            None => return,
        };
        match requested {
            Ok(()) => {
                if let Some(entry) = self.engines.get_mut(&id) {
                    entry.form_check_pending = true;
                }
            }
            // 검사할 수 없는 문서: 결과를 모르는 것으로 보고 그대로 진행한다.
            Err(e) => self.on_form_check_done(id, target, Err(e)),
        }
    }

    fn on_form_check_done(
        &mut self,
        id: TabId,
        target: TabState,
        result: Result<String, EngineError>,
    ) {
        if let Some(entry) = self.engines.get_mut(&id) {
            entry.form_check_pending = false;
        }
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        // 검사하는 사이 탭이 다시 쓰이기 시작했거나 이미 다른 상태가 되었으면 버린다.
        if tab.state() != TabState::Idle {
            return;
        }
        // 스크립트를 실행할 수 없는 문서(오류 페이지 등)는 입력이 없는 것으로 본다.
        let dirty = match result {
            Ok(json) => json.trim() == "true",
            Err(e) => {
                tracing::debug!("{id} 폼 입력 검사 실패: {e}");
                false
            }
        };
        if dirty && !tab.protection().form_input {
            tracing::info!("{id} 입력 중인 폼 감지: 자동 언로드하지 않습니다");
        }
        tab.protection_mut().form_input = dirty;
        self.apply_policy_state(id, target);
    }

    /// 엔진 생성 중이거나 페이지를 불러오는 중인 탭은 자동 정책 대상에서 뺀다.
    fn is_busy(&self, id: TabId) -> bool {
        self.engines.get(&id).is_none_or(|e| {
            e.loading
                || matches!(
                    e.slot,
                    EngineSlot::WaitingEnvironment | EngineSlot::Creating
                )
        })
    }

    /// 탭 상태에 맞게 WebView 의 표시 여부, 영역, 메모리 목표 수준을 맞춘다.
    fn sync_engine(&self, id: TabId) {
        let Some(tab) = self.tabs.get(id) else { return };
        let Some(w) = self.webview(id) else { return };
        let active = tab.state() == TabState::Active;
        let visible = active && !self.minimized;
        if visible {
            let _ = w.set_bounds(self.content);
        }
        if let Err(e) = w.set_visible(visible) {
            tracing::warn!("{id} 표시 상태 변경 실패: {e}");
        }
        // 숨긴 탭은 WebView2 에 메모리 사용을 줄이라고 알린다 (ICoreWebView2_19 를 지원하는 Runtime 에서만 동작).
        match w.set_low_memory_target(!active) {
            Ok(applied) => {
                if !applied {
                    tracing::debug!("MemoryUsageTargetLevel 미지원 Runtime");
                }
            }
            Err(e) => tracing::debug!("{id} 메모리 목표 수준 설정 실패: {e}"),
        }
    }

    // ── 명령 ───────────────────────────────────────────────────────────

    fn execute(&mut self, cmd: Command) {
        let active = self.tabs.active_id();
        match cmd {
            Command::NewTab => {
                self.open_tab("about:blank".to_owned(), InsertPosition::End, true);
                self.focus_address();
            }
            Command::CloseTab => {
                if let Some(id) = active {
                    self.close_tab(id);
                }
            }
            Command::NextTab | Command::PrevTab => {
                let offset = if cmd == Command::NextTab { 1 } else { -1 };
                if let Some(id) = active.and_then(|a| self.tabs.neighbor(a, offset)) {
                    self.activate(id);
                }
            }
            Command::MoveTabLeft => self.move_active_tab(-1),
            Command::MoveTabRight => self.move_active_tab(1),
            Command::SelectTab(index) => {
                if let Some(id) = self.tabs.id_at(index) {
                    self.activate(id);
                }
            }
            Command::SelectLastTab => {
                if let Some(id) = self
                    .tabs
                    .len()
                    .checked_sub(1)
                    .and_then(|i| self.tabs.id_at(i))
                {
                    self.activate(id);
                }
            }
            Command::FocusAddress => self.focus_address(),
            Command::Back => self.with_active_webview(|w| w.go_back()),
            Command::Forward => self.with_active_webview(|w| w.go_forward()),
            Command::Reload => self.reload_active(),
            Command::ReloadOrStop => {
                let loading = active
                    .and_then(|id| self.engines.get(&id))
                    .is_some_and(|e| e.loading);
                if loading {
                    self.with_active_webview(|w| w.stop());
                } else {
                    self.reload_active();
                }
            }
            Command::NavigateAddress => {
                let input = ui::get_text(self.controls.address);
                match address::resolve(&input, &self.search_template) {
                    Ok(url) => self.navigate_active(url),
                    Err(e) => self.set_status(&e.to_string()),
                }
            }
            Command::CancelAddressEdit => {
                self.update_address_bar();
                self.focus_content_or_address();
            }
        }
    }

    fn reload_active(&mut self) {
        let Some(id) = self.tabs.active_id() else {
            return;
        };
        let failed = self
            .engines
            .get(&id)
            .is_some_and(|e| matches!(e.slot, EngineSlot::Failed));
        if failed && matches!(self.env, EnvState::Ready(_)) {
            // 생성에 실패한 탭은 새로고침으로 WebView 를 다시 만든다.
            self.spawn_engine(id);
            return;
        }
        self.with_active_webview(|w| w.reload());
    }

    fn navigate_active(&mut self, url: String) {
        let Some(id) = self.tabs.active_id() else {
            return;
        };
        if let Some(tab) = self.tabs.get_mut(id) {
            tab.set_url(url.clone());
        }
        // 엔진이 아직 준비되지 않았으면 준비 완료 시 저장된 URL 로 이동한다.
        if let Some(w) = self.webview(id) {
            if let Err(e) = w.navigate(&url) {
                self.set_status(&format!("이동할 수 없습니다: {e}"));
                return;
            }
        }
        self.update_address_bar();
        self.focus_content_or_address();
    }

    fn with_active_webview(&mut self, f: impl FnOnce(&WebViewTab) -> noah_webview2::Result<()>) {
        if let Some(w) = self.active_webview() {
            if let Err(e) = f(w) {
                tracing::warn!("명령 실패: {e}");
            }
        }
    }

    // ── 화면 갱신 ──────────────────────────────────────────────────────

    fn relayout(&mut self) {
        self.content = self.controls.layout(self.hwnd, self.dpi);
        if let Some(w) = self.active_webview() {
            let _ = w.set_bounds(self.content);
        }
    }

    fn on_active_changed(&mut self) {
        let index = self.tabs.active_id().and_then(|id| self.tabs.index_of(id));
        self.controls.tab_strip_select(index);
        self.update_address_bar();
        self.update_toolbar();
        self.update_window_title();
        self.set_status("");
        self.pending_notice = None; // 다른 탭의 로드에 붙지 않게 한다
        self.focus_content_or_address();
    }

    fn rebuild_tab_strip(&self) {
        self.controls.tab_strip_clear();
        for (index, tab) in self.tabs.iter().enumerate() {
            let label = ui::tab_label(
                tab.display_title(),
                tab.protection().media_playing,
                tab.state(),
            );
            self.controls.tab_strip_insert(index, &label);
        }
        let index = self.tabs.active_id().and_then(|id| self.tabs.index_of(id));
        self.controls.tab_strip_select(index);
    }

    fn update_tab_item(&self, id: TabId) {
        if let (Some(index), Some(tab)) = (self.tabs.index_of(id), self.tabs.get(id)) {
            let label = ui::tab_label(
                tab.display_title(),
                tab.protection().media_playing,
                tab.state(),
            );
            self.controls.tab_strip_set(index, &label);
        }
    }

    fn update_address_bar(&self) {
        let url = self.tabs.active().map(|t| t.url()).unwrap_or_default();
        let text = if url == "about:blank" { "" } else { url };
        ui::set_text(self.controls.address, text);
    }

    fn update_toolbar(&self) {
        let entry = self.tabs.active_id().and_then(|id| self.engines.get(&id));
        let (back, forward, loading) = entry.map_or((false, false, false), |e| {
            (e.can_go_back, e.can_go_forward, e.loading)
        });
        // SAFETY: 유효한 자식 컨트롤 핸들.
        unsafe {
            let _ = EnableWindow(self.controls.back, back);
            let _ = EnableWindow(self.controls.forward, forward);
        }
        let glyphs = &self.fonts.glyphs;
        ui::set_text(
            self.controls.reload,
            if loading { glyphs.stop } else { glyphs.reload },
        );
    }

    fn update_window_title(&self) {
        let mut title = match self.tabs.active() {
            Some(tab) => format!("{} - {APP_NAME}", tab.display_title()),
            None => APP_NAME.to_owned(),
        };
        if self.mcp.is_some() {
            title.push_str(" [AI 제어 연결]");
        }
        ui::set_text(self.hwnd, &title);
    }

    fn set_status(&self, text: &str) {
        self.controls.set_status(0, text);
    }

    fn update_memory(&self) {
        let mut samples = Vec::with_capacity(8);
        let mut unreadable = 0usize;
        match own_process_sample() {
            Some(s) => samples.push(s),
            None => unreadable += 1,
        }
        if let EnvState::Ready(env) = &self.env {
            match env.processes() {
                Ok(list) => {
                    for (pid, kind) in list {
                        match process_sample(pid, kind) {
                            Some(s) => samples.push(s),
                            None => unreadable += 1,
                        }
                    }
                }
                Err(e) => tracing::debug!("WebView2 프로세스 목록 조회 실패: {e}"),
            }
        }
        let report = MemoryReport::from_samples(&samples, unreadable);
        self.controls.set_status(1, &report.summary_line());
        tracing::trace!("메모리\n{}", report.detail_text());
    }

    // ── 포커스 ─────────────────────────────────────────────────────────

    fn address_has_focus(&self) -> bool {
        // SAFETY: 현재 스레드의 포커스 창 조회.
        unsafe { GetFocus() == self.controls.address }
    }

    fn focus_address(&self) {
        // SAFETY: 유효한 자식 컨트롤 핸들.
        unsafe {
            let _ = SetFocus(Some(self.controls.address));
            SendMessageW(
                self.controls.address,
                EM_SETSEL,
                Some(WPARAM(0)),
                Some(LPARAM(-1)),
            );
        }
    }

    /// 빈 탭이면 주소창, 아니면 페이지에 포커스를 준다.
    /// 엔진이 아직 없으면 아무것도 하지 않는다: 준비 완료(`on_engine_ready`) 시 다시 호출된다.
    /// (주소창에 포커스를 주면 이후 사용자 입력 중으로 오인해 주소 갱신이 멈추기 때문.)
    fn focus_content_or_address(&self) {
        let blank = self.tabs.active().is_none_or(|t| t.url() == "about:blank");
        if blank {
            self.focus_address();
        } else if let Some(w) = self.active_webview() {
            let _ = w.focus();
        }
    }

    // ── 조회 ───────────────────────────────────────────────────────────

    fn webview(&self, id: TabId) -> Option<&WebViewTab> {
        self.engines.get(&id).and_then(EngineEntry::webview)
    }

    fn active_webview(&self) -> Option<&WebViewTab> {
        self.tabs.active_id().and_then(|id| self.webview(id))
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // 창을 닫을 때의 탭 목록을 남긴다 (마지막 탭을 닫아 종료했으면 빈 세션).
        self.save_session();
        // SAFETY: start() 에서 설정한 타이머. 창이 이미 파괴 중이어도 호출은 안전하다.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), MEMORY_TIMER_ID);
            let _ = KillTimer(Some(self.hwnd), RECOVERY_TIMER_ID);
        }
        // 모든 WebView 를 환경보다 먼저 해제한다 (핸들러 해제 → 컨트롤러 Close).
        let count = self.engines.len();
        self.engines.clear();
        self.env = EnvState::Failed;
        tracing::info!("자원 정리 완료 (WebView {count}개 해제)");
    }
}
