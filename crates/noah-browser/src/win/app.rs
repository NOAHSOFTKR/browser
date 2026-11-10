//! 브라우저 앱 상태와 동작. Core 의 결정(탭 상태/엔진 동작)을 WebView2 어댑터 호출로 옮긴다.

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use noah_core::address::{self, DEFAULT_SEARCH_TEMPLATE};
use noah_core::memory::MemoryReport;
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

use super::ui::{self, Controls, Fonts};
use super::{post_event, AppEvent, APP_NAME, WM_APP_RELAYOUT};
use crate::commands::{command_for_chord, Command};

const MEMORY_TIMER_ID: usize = 1;
const MEMORY_INTERVAL_MS: u32 = 5_000;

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
    Failed,
}

/// 탭별 엔진 인스턴스와 표시 상태.
struct EngineEntry {
    slot: EngineSlot,
    loading: bool,
    can_go_back: bool,
    can_go_forward: bool,
}

impl EngineEntry {
    fn new(slot: EngineSlot) -> Self {
        Self {
            slot,
            loading: false,
            can_go_back: false,
            can_go_forward: false,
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
}

impl App {
    pub fn new(hwnd: HWND, user_data_folder: PathBuf) -> WinResult<Self> {
        // SAFETY: 유효한 창 핸들에 대한 DPI 조회와 모듈 핸들 조회.
        let (dpi, instance) = unsafe {
            let dpi = GetDpiForWindow(hwnd);
            let instance: HINSTANCE = GetModuleHandleW(None)?.into();
            (if dpi == 0 { 96 } else { dpi }, instance)
        };
        let fonts = Fonts::new(dpi);
        let controls = Controls::create(hwnd, instance, &fonts.glyphs)?;
        controls.apply_fonts(&fonts);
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
        };
        app.relayout();
        Ok(app)
    }

    pub fn address_hwnd(&self) -> HWND {
        self.controls.address
    }

    pub fn take_dialog(&mut self) -> Option<(String, bool)> {
        self.pending_dialog.take()
    }

    /// WebView2 환경 생성을 시작하고 첫 탭을 연다.
    pub fn start(&mut self, start_url: &str) {
        let config = EnvironmentConfig {
            user_data_folder: self.user_data_folder.clone(),
            additional_browser_arguments: None,
        };
        if let Err(e) = Environment::create_async(&config, |result| {
            post_event(AppEvent::EnvironmentReady(result));
        }) {
            self.fail_environment(e);
        }
        self.open_tab(start_url.to_owned(), InsertPosition::End, true);
        // SAFETY: 유효한 창 핸들. 타이머는 Drop 에서 해제한다.
        unsafe { SetTimer(Some(self.hwnd), MEMORY_TIMER_ID, MEMORY_INTERVAL_MS, None) };
        self.update_memory();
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
            AppEvent::EnvironmentReady(Ok(env)) => {
                tracing::info!("WebView2 환경 준비 완료");
                self.env = EnvState::Ready(env);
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
            AppEvent::EnvironmentReady(Err(e)) => self.fail_environment(e),
            AppEvent::EngineReady(id, result) => self.on_engine_ready(id, result),
            AppEvent::Engine(id, event) => self.on_engine_event(id, event),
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
            WM_TIMER if wparam.0 == MEMORY_TIMER_ID => {
                if !self.minimized {
                    self.update_memory();
                }
                Some(LRESULT(0))
            }
            _ => None,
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
        let callbacks = TabCallbacks {
            on_event: Rc::new(move |event| post_event(AppEvent::Engine(id, event))),
            on_accelerator: Rc::new(|chord| match command_for_chord(chord) {
                Some(cmd) => {
                    post_event(AppEvent::Command(cmd));
                    true
                }
                None => false,
            }),
        };
        let result = env.create_tab_async(self.hwnd, callbacks, move |result| {
            post_event(AppEvent::EngineReady(id, result));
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
        match result {
            Ok(webview) => {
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
                        String::new()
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
                    ProcessFailure::BrowserExited => {
                        "WebView2 브라우저 프로세스가 종료되었습니다. 프로그램을 다시 시작해 주세요."
                    }
                    ProcessFailure::RenderExited | ProcessFailure::FrameRenderExited => {
                        "페이지 프로세스가 종료되었습니다. 새로고침(F5)해 주세요."
                    }
                    ProcessFailure::RenderUnresponsive => "페이지가 응답하지 않습니다.",
                    ProcessFailure::GpuExited | ProcessFailure::Other(_) => "",
                };
                if !message.is_empty() && (is_active || kind == ProcessFailure::BrowserExited) {
                    self.set_status(message);
                }
            }
            EngineEvent::AudioPlayingChanged(playing) => {
                if let Some(tab) = self.tabs.get_mut(id) {
                    tab.protection_mut().media_playing = playing;
                }
                self.update_tab_item(id);
            }
        }
    }

    fn activate(&mut self, id: TabId) {
        match self
            .tabs
            .activate(id, TransitionCause::User, Instant::now())
        {
            Ok(activation) => {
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
        match self.tabs.close(id, TransitionCause::User, Instant::now()) {
            Ok(closure) => {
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
                    return;
                }
                self.rebuild_tab_strip();
                self.on_active_changed();
            }
            Err(e) => self.set_status(&e.to_string()),
        }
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
            EngineAction::Suspend
            | EngineAction::Resume
            | EngineAction::ResumeAndShow
            | EngineAction::Release
            | EngineAction::Recreate
            | EngineAction::RecreateAndShow => {
                // Phase 1 의 UI 는 이 전환을 요청하지 않는다. Phase 2 에서 절전/언로드와 함께 구현한다.
                tracing::warn!("{id} 엔진 동작 {action:?} 는 아직 구현되지 않았습니다 (Phase 2)");
                self.sync_engine(id);
            }
        }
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
        self.focus_content_or_address();
    }

    fn rebuild_tab_strip(&self) {
        self.controls.tab_strip_clear();
        for (index, tab) in self.tabs.iter().enumerate() {
            let label = ui::tab_label(tab.display_title(), tab.protection().media_playing);
            self.controls.tab_strip_insert(index, &label);
        }
        let index = self.tabs.active_id().and_then(|id| self.tabs.index_of(id));
        self.controls.tab_strip_select(index);
    }

    fn update_tab_item(&self, id: TabId) {
        if let (Some(index), Some(tab)) = (self.tabs.index_of(id), self.tabs.get(id)) {
            let label = ui::tab_label(tab.display_title(), tab.protection().media_playing);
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
        let title = match self.tabs.active() {
            Some(tab) => format!("{} - {APP_NAME}", tab.display_title()),
            None => APP_NAME.to_owned(),
        };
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
        // SAFETY: start() 에서 설정한 타이머. 창이 이미 파괴 중이어도 호출은 안전하다.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), MEMORY_TIMER_ID);
        }
        // 모든 WebView 를 환경보다 먼저 해제한다 (핸들러 해제 → 컨트롤러 Close).
        let count = self.engines.len();
        self.engines.clear();
        self.env = EnvState::Failed;
        tracing::info!("자원 정리 완료 (WebView {count}개 해제)");
    }
}
