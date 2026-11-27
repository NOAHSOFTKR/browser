use std::cell::{Cell, RefCell};
use std::rc::Rc;

use noah_core::input::KeyChord;
use webview2_com::{
    take_pwstr, AcceleratorKeyPressedEventHandler, DocumentTitleChangedEventHandler,
    DownloadStartingEventHandler, ExecuteScriptCompletedHandler, HistoryChangedEventHandler,
    IsDocumentPlayingAudioChangedEventHandler,
    Microsoft::Web::WebView2::Win32::{
        ICoreWebView2, ICoreWebView2Controller, ICoreWebView2_13, ICoreWebView2_19,
        ICoreWebView2_3, ICoreWebView2_4, ICoreWebView2_8, COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS,
        COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_KEY_UP,
        COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL, COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC,
        COREWEBVIEW2_PREFERRED_COLOR_SCHEME_AUTO, COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK,
        COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT, COREWEBVIEW2_PROCESS_FAILED_KIND,
        COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
        COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED,
        COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED,
        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE,
        COREWEBVIEW2_PROCESS_FAILED_KIND_UNKNOWN_PROCESS_EXITED,
        COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN,
    },
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, ProcessFailedEventHandler, SourceChangedEventHandler,
    StateChangedEventHandler, TrySuspendCompletedHandler,
};
use windows::core::{Interface, BOOL, HSTRING, PWSTR};
use windows::Win32::Foundation::RECT;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};

use crate::error::{EngineError, Result};
use crate::Bounds;
use webview2_com::CallDevToolsProtocolMethodCompletedHandler;

/// 엔진이 앱에 알리는 이벤트. 데이터가 필요한 경우 앱이 [`WebViewTab`] 에서 다시 조회한다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineEvent {
    TitleChanged,
    SourceChanged,
    HistoryChanged,
    NavigationStarting,
    NavigationCompleted {
        success: bool,
        web_error_status: i32,
    },
    /// 웹페이지가 새 창을 요청함. 어댑터는 이미 `Handled = true` 로 처리하여 팝업 창을 막았다.
    /// URI 는 신뢰할 수 없는 웹페이지 입력이므로 앱이 검증해야 한다.
    NewWindowRequested {
        uri: String,
        user_initiated: bool,
    },
    ProcessFailed(ProcessFailure),
    AudioPlayingChanged(bool),
    /// 이 탭에서 시작한 다운로드 중 진행 중인 것이 있는지가 바뀜.
    DownloadsChanged(bool),
}

/// 웹페이지의 `prefers-color-scheme` 값.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorScheme {
    /// Windows 앱 모드 설정을 따른다 (WebView2 기본값).
    Auto,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessFailure {
    /// 브라우저 프로세스 종료: 이 환경의 모든 WebView 가 동작하지 않는다.
    BrowserExited,
    RenderExited,
    FrameRenderExited,
    RenderUnresponsive,
    GpuExited,
    Other(i32),
}

/// 탭 이벤트 콜백. UI 스레드에서 동기 호출되므로 짧게 처리해야 하며,
/// 앱 상태를 직접 빌리기보다 메시지 큐에 넣는 방식을 권장한다 (재진입 방지).
#[derive(Clone)]
pub struct TabCallbacks {
    pub on_event: Rc<dyn Fn(EngineEvent)>,
    /// WebView 에 포커스가 있을 때 눌린 단축키. `true` 를 반환하면 웹페이지로 전달하지 않는다.
    pub on_accelerator: Rc<dyn Fn(KeyChord) -> bool>,
}

/// 등록한 이벤트 핸들러 토큰. drop 시 모두 해제한다.
enum Registration {
    DocumentTitleChanged(i64),
    SourceChanged(i64),
    HistoryChanged(i64),
    NavigationStarting(i64),
    NavigationCompleted(i64),
    NewWindowRequested(i64),
    ProcessFailed(i64),
    AudioPlaying(ICoreWebView2_8, i64),
    DownloadStarting(ICoreWebView2_4, i64),
    AcceleratorKeyPressed(i64),
}

/// 하나의 탭에 대응하는 WebView2 컨트롤러.
pub struct WebViewTab {
    controller: ICoreWebView2Controller,
    webview: ICoreWebView2,
    registrations: Vec<Registration>,
}

impl WebViewTab {
    pub(crate) fn attach(
        controller: ICoreWebView2Controller,
        callbacks: TabCallbacks,
    ) -> Result<Self> {
        // SAFETY: 생성 완료 콜백이 넘긴 유효한 컨트롤러이다.
        let webview = unsafe { controller.CoreWebView2() }?;
        // 이후 단계가 실패해도 Drop 이 등록된 핸들러를 해제하고 컨트롤러를 닫는다.
        let mut tab = WebViewTab {
            controller,
            webview,
            registrations: Vec::with_capacity(9),
        };
        tab.configure_settings()?;
        tab.register_handlers(callbacks)?;
        Ok(tab)
    }

    fn configure_settings(&self) -> Result<()> {
        // SAFETY: 단순 COM setter 호출.
        unsafe {
            let settings = self.webview.Settings()?;
            // 앱은 페이지와 메시지 채널/호스트 객체를 쓰지 않는다. 꺼 두면 웹페이지가
            // 네이티브 코드로 메시지를 보내는 경로 자체가 없어진다.
            settings.SetIsWebMessageEnabled(false)?;
            settings.SetAreHostObjectsAllowed(false)?;
            settings.SetIsStatusBarEnabled(true)?;
            settings.SetAreDefaultContextMenusEnabled(true)?;
            settings.SetAreDevToolsEnabled(true)?;
        }
        Ok(())
    }

    fn register_handlers(&mut self, callbacks: TabCallbacks) -> Result<()> {
        let TabCallbacks {
            on_event,
            on_accelerator,
        } = callbacks;

        // SAFETY (이 함수의 모든 unsafe 블록): 유효한 COM 객체에 핸들러를 등록하고,
        // 반환된 토큰을 즉시 `registrations` 에 보관하여 Drop 에서 해제한다.
        let mut token = 0i64;

        let f = on_event.clone();
        unsafe {
            self.webview.add_DocumentTitleChanged(
                &DocumentTitleChangedEventHandler::create(Box::new(move |_, _| {
                    f(EngineEvent::TitleChanged);
                    Ok(())
                })),
                &mut token,
            )
        }?;
        self.registrations
            .push(Registration::DocumentTitleChanged(token));

        let f = on_event.clone();
        unsafe {
            self.webview.add_SourceChanged(
                &SourceChangedEventHandler::create(Box::new(move |_, _| {
                    f(EngineEvent::SourceChanged);
                    Ok(())
                })),
                &mut token,
            )
        }?;
        self.registrations.push(Registration::SourceChanged(token));

        let f = on_event.clone();
        unsafe {
            self.webview.add_HistoryChanged(
                &HistoryChangedEventHandler::create(Box::new(move |_, _| {
                    f(EngineEvent::HistoryChanged);
                    Ok(())
                })),
                &mut token,
            )
        }?;
        self.registrations.push(Registration::HistoryChanged(token));

        let f = on_event.clone();
        unsafe {
            self.webview.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, _| {
                    f(EngineEvent::NavigationStarting);
                    Ok(())
                })),
                &mut token,
            )
        }?;
        self.registrations
            .push(Registration::NavigationStarting(token));

        let f = on_event.clone();
        unsafe {
            self.webview.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                    let mut success = BOOL(1);
                    let mut status = COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;
                    if let Some(args) = args {
                        let _ = args.IsSuccess(&mut success);
                        let _ = args.WebErrorStatus(&mut status);
                    }
                    f(EngineEvent::NavigationCompleted {
                        success: success.as_bool(),
                        web_error_status: status.0,
                    });
                    Ok(())
                })),
                &mut token,
            )
        }?;
        self.registrations
            .push(Registration::NavigationCompleted(token));

        let f = on_event.clone();
        unsafe {
            self.webview.add_NewWindowRequested(
                &NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        // 팝업 창을 만들지 않는다. 앱이 검증 후 새 탭으로 연다.
                        let _ = args.SetHandled(true);
                        let mut uri = PWSTR::null();
                        let uri = if args.Uri(&mut uri).is_ok() {
                            take_pwstr(uri)
                        } else {
                            String::new()
                        };
                        let mut user_initiated = BOOL(0);
                        let _ = args.IsUserInitiated(&mut user_initiated);
                        f(EngineEvent::NewWindowRequested {
                            uri,
                            user_initiated: user_initiated.as_bool(),
                        });
                    }
                    Ok(())
                })),
                &mut token,
            )
        }?;
        self.registrations
            .push(Registration::NewWindowRequested(token));

        let f = on_event.clone();
        unsafe {
            self.webview.add_ProcessFailed(
                &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_UNKNOWN_PROCESS_EXITED;
                    if let Some(args) = args {
                        let _ = args.ProcessFailedKind(&mut kind);
                    }
                    f(EngineEvent::ProcessFailed(map_failure(kind)));
                    Ok(())
                })),
                &mut token,
            )
        }?;
        self.registrations.push(Registration::ProcessFailed(token));

        // ICoreWebView2_4: 다운로드 추적 → 진행 중인 다운로드가 있는 탭은 언로드하지 않는다.
        // 미지원 Runtime 이면 등록하지 않는다.
        if let Ok(webview4) = self.webview.cast::<ICoreWebView2_4>() {
            let f = on_event.clone();
            let active = Rc::new(Cell::new(0u32));
            unsafe {
                webview4.add_DownloadStarting(
                    &DownloadStartingEventHandler::create(Box::new(move |_, args| {
                        let Some(args) = args else { return Ok(()) };
                        let operation = args.DownloadOperation()?;
                        active.set(active.get() + 1);
                        f(EngineEvent::DownloadsChanged(true));
                        // 핸들러가 작업 객체를 붙잡아 두었다가 다운로드가 끝나면 놓는다.
                        // 끝난 뒤 다시 집계하지 않게 하는 표시이기도 하다.
                        let keep = RefCell::new(Some(operation.clone()));
                        let active = active.clone();
                        let f = f.clone();
                        let mut token = 0i64;
                        operation.add_StateChanged(
                            &StateChangedEventHandler::create(Box::new(move |sender, _| {
                                let Some(sender) = sender else { return Ok(()) };
                                let mut state = COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS;
                                sender.State(&mut state)?;
                                if state != COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS
                                    && keep.borrow_mut().take().is_some()
                                {
                                    active.set(active.get().saturating_sub(1));
                                    f(EngineEvent::DownloadsChanged(active.get() > 0));
                                }
                                Ok(())
                            })),
                            &mut token,
                        )?;
                        Ok(())
                    })),
                    &mut token,
                )
            }?;
            self.registrations
                .push(Registration::DownloadStarting(webview4, token));
        }

        // ICoreWebView2_8: 오디오 재생 감지 → 자동 절전 보호에 사용. 미지원 Runtime 이면 등록하지 않는다.
        if let Ok(webview8) = self.webview.cast::<ICoreWebView2_8>() {
            let f = on_event;
            unsafe {
                webview8.add_IsDocumentPlayingAudioChanged(
                    &IsDocumentPlayingAudioChangedEventHandler::create(Box::new(
                        move |sender, _| {
                            let playing = sender
                                .and_then(|s| s.cast::<ICoreWebView2_8>().ok())
                                .map(|s| {
                                    let mut playing = BOOL(0);
                                    let _ = s.IsDocumentPlayingAudio(&mut playing);
                                    playing.as_bool()
                                })
                                .unwrap_or(false);
                            f(EngineEvent::AudioPlayingChanged(playing));
                            Ok(())
                        },
                    )),
                    &mut token,
                )
            }?;
            self.registrations
                .push(Registration::AudioPlaying(webview8, token));
        }

        let accel = on_accelerator;
        unsafe {
            self.controller.add_AcceleratorKeyPressed(
                &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let mut kind = COREWEBVIEW2_KEY_EVENT_KIND_KEY_UP;
                    args.KeyEventKind(&mut kind)?;
                    let system = kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN;
                    if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && !system {
                        return Ok(());
                    }
                    let mut vk = 0u32;
                    args.VirtualKey(&mut vk)?;
                    let chord = KeyChord {
                        vk,
                        ctrl: GetKeyState(i32::from(VK_CONTROL.0)) < 0,
                        shift: GetKeyState(i32::from(VK_SHIFT.0)) < 0,
                        alt: system || GetKeyState(i32::from(VK_MENU.0)) < 0,
                    };
                    if accel(chord) {
                        args.SetHandled(true)?;
                    }
                    Ok(())
                })),
                &mut token,
            )
        }?;
        self.registrations
            .push(Registration::AcceleratorKeyPressed(token));

        Ok(())
    }

    pub fn navigate(&self, url: &str) -> Result<()> {
        // SAFETY: HSTRING 은 호출 동안 유효하다.
        unsafe { self.webview.Navigate(&HSTRING::from(url)) }?;
        Ok(())
    }

    pub fn go_back(&self) -> Result<()> {
        // SAFETY: 단순 COM 호출.
        unsafe { self.webview.GoBack() }?;
        Ok(())
    }

    pub fn go_forward(&self) -> Result<()> {
        // SAFETY: 단순 COM 호출.
        unsafe { self.webview.GoForward() }?;
        Ok(())
    }

    pub fn reload(&self) -> Result<()> {
        // SAFETY: 단순 COM 호출.
        unsafe { self.webview.Reload() }?;
        Ok(())
    }

    pub fn stop(&self) -> Result<()> {
        // SAFETY: 단순 COM 호출.
        unsafe { self.webview.Stop() }?;
        Ok(())
    }

    /// 현재 문서 URL.
    pub fn source(&self) -> Result<String> {
        let mut uri = PWSTR::null();
        // SAFETY: CoTaskMem 문자열 출력, take_pwstr 가 해제한다.
        unsafe { self.webview.Source(&mut uri) }?;
        Ok(take_pwstr(uri))
    }

    /// 현재 문서 제목.
    pub fn title(&self) -> Result<String> {
        let mut title = PWSTR::null();
        // SAFETY: CoTaskMem 문자열 출력, take_pwstr 가 해제한다.
        unsafe { self.webview.DocumentTitle(&mut title) }?;
        Ok(take_pwstr(title))
    }

    pub fn can_go_back(&self) -> bool {
        let mut value = BOOL(0);
        // SAFETY: 출력 포인터 getter.
        unsafe { self.webview.CanGoBack(&mut value) }.is_ok() && value.as_bool()
    }

    pub fn can_go_forward(&self) -> bool {
        let mut value = BOOL(0);
        // SAFETY: 출력 포인터 getter.
        unsafe { self.webview.CanGoForward(&mut value) }.is_ok() && value.as_bool()
    }

    /// 표시/숨김. 숨긴 WebView 는 렌더링을 멈추고 자원 사용을 줄인다.
    pub fn set_visible(&self, visible: bool) -> Result<()> {
        // SAFETY: 단순 COM setter.
        unsafe { self.controller.SetIsVisible(visible) }?;
        Ok(())
    }

    pub fn set_bounds(&self, b: Bounds) -> Result<()> {
        let rect = RECT {
            left: b.left,
            top: b.top,
            right: b.right,
            bottom: b.bottom,
        };
        // SAFETY: 단순 COM setter.
        unsafe { self.controller.SetBounds(rect) }?;
        Ok(())
    }

    /// 부모 창이 이동했음을 알린다 (드롭다운/팝업 위치 보정).
    pub fn notify_parent_window_position_changed(&self) -> Result<()> {
        // SAFETY: 단순 COM 호출.
        unsafe { self.controller.NotifyParentWindowPositionChanged() }?;
        Ok(())
    }

    pub fn focus(&self) -> Result<()> {
        // SAFETY: 단순 COM 호출.
        unsafe {
            self.controller
                .MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC)
        }?;
        Ok(())
    }

    /// 페이지(최상위 문서)에서 스크립트를 실행하고 결과를 JSON 문자열로 돌려준다.
    /// 결과는 웹페이지가 만든 값이므로 신뢰할 수 없는 입력으로 다뤄야 한다.
    pub fn execute_script<F>(&self, script: &str, done: F) -> Result<()>
    where
        F: FnOnce(Result<String>) + 'static,
    {
        let handler = ExecuteScriptCompletedHandler::create(Box::new(move |result, json| {
            done(result.map(|()| json).map_err(EngineError::from));
            Ok(())
        }));
        // SAFETY: HSTRING 은 호출 동안 유효하고, 핸들러는 유효한 COM 객체이다.
        unsafe { self.webview.ExecuteScript(&HSTRING::from(script), &handler) }?;
        Ok(())
    }

    /// DevTools Protocol 메서드를 호출하고 결과를 JSON 문자열로 돌려준다.
    /// 프로세스 안에서만 쓰며 원격 디버깅 포트는 열지 않는다.
    pub fn call_cdp<F>(&self, method: &str, params_json: &str, done: F) -> Result<()>
    where
        F: FnOnce(Result<String>) + 'static,
    {
        let handler =
            CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |result, json| {
                done(result.map(|()| json).map_err(EngineError::from));
                Ok(())
            }));
        // SAFETY: HSTRING 은 호출 동안 유효하고, 핸들러는 유효한 COM 객체이다.
        unsafe {
            self.webview.CallDevToolsProtocolMethod(
                &HSTRING::from(method),
                &HSTRING::from(params_json),
                &handler,
            )
        }?;
        Ok(())
    }

    /// 메모리 사용 목표 수준 설정 (ICoreWebView2_19).
    /// 지원하지 않는 Runtime 이면 `Ok(false)`.
    pub fn set_low_memory_target(&self, low: bool) -> Result<bool> {
        let Ok(webview19) = self.webview.cast::<ICoreWebView2_19>() else {
            return Ok(false);
        };
        let level = if low {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
        } else {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
        };
        // SAFETY: 단순 COM setter.
        unsafe { webview19.SetMemoryUsageTargetLevel(level) }?;
        Ok(true)
    }

    /// 웹페이지에 알릴 선호 색 구성 (`prefers-color-scheme`, ICoreWebView2_13 의 프로필 설정).
    /// 프로필 단위 설정이라 같은 User Data Folder 를 쓰는 모든 탭에 적용된다.
    /// 지원하지 않는 Runtime 이면 `Ok(false)`.
    pub fn set_color_scheme(&self, scheme: ColorScheme) -> Result<bool> {
        let Ok(webview13) = self.webview.cast::<ICoreWebView2_13>() else {
            return Ok(false);
        };
        let value = match scheme {
            ColorScheme::Auto => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_AUTO,
            ColorScheme::Light => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT,
            ColorScheme::Dark => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK,
        };
        // SAFETY: 단순 COM getter/setter.
        unsafe { webview13.Profile()?.SetPreferredColorScheme(value) }?;
        Ok(true)
    }

    /// 렌더러 일시 중지 시도 (ICoreWebView2_3). WebView 가 숨김 상태여야 한다.
    /// `done(Ok(true))` 면 중지됨, `Ok(false)` 면 Runtime 이 거부함 (미디어 재생 등).
    pub fn try_suspend<F>(&self, done: F) -> Result<()>
    where
        F: FnOnce(Result<bool>) + 'static,
    {
        let webview3: ICoreWebView2_3 = self
            .webview
            .cast()
            .map_err(|_| EngineError::Unsupported("TrySuspend(ICoreWebView2_3)"))?;
        let handler = TrySuspendCompletedHandler::create(Box::new(move |result, suspended| {
            done(result.map(|()| suspended).map_err(EngineError::from));
            Ok(())
        }));
        // SAFETY: 유효한 COM 객체와 핸들러.
        unsafe { webview3.TrySuspend(&handler) }?;
        Ok(())
    }

    /// 일시 중지 해제.
    pub fn resume(&self) -> Result<()> {
        let webview3: ICoreWebView2_3 = self
            .webview
            .cast()
            .map_err(|_| EngineError::Unsupported("Resume(ICoreWebView2_3)"))?;
        // SAFETY: 단순 COM 호출.
        unsafe { webview3.Resume() }?;
        Ok(())
    }

    pub fn is_suspended(&self) -> bool {
        let Ok(webview3) = self.webview.cast::<ICoreWebView2_3>() else {
            return false;
        };
        let mut value = BOOL(0);
        // SAFETY: 출력 포인터 getter.
        unsafe { webview3.IsSuspended(&mut value) }.is_ok() && value.as_bool()
    }

    /// 이 WebView 가 속한 브라우저 프로세스 ID.
    pub fn browser_process_id(&self) -> Option<u32> {
        let mut pid = 0u32;
        // SAFETY: 출력 포인터 getter.
        unsafe { self.webview.BrowserProcessId(&mut pid) }
            .ok()
            .map(|()| pid)
    }
}

impl Drop for WebViewTab {
    fn drop(&mut self) {
        for registration in self.registrations.drain(..) {
            // SAFETY: 등록 시 받은 토큰으로 같은 객체에서 해제한다. 컨트롤러를 닫기 전에 수행한다.
            let result = unsafe {
                match registration {
                    Registration::DocumentTitleChanged(t) => {
                        self.webview.remove_DocumentTitleChanged(t)
                    }
                    Registration::SourceChanged(t) => self.webview.remove_SourceChanged(t),
                    Registration::HistoryChanged(t) => self.webview.remove_HistoryChanged(t),
                    Registration::NavigationStarting(t) => {
                        self.webview.remove_NavigationStarting(t)
                    }
                    Registration::NavigationCompleted(t) => {
                        self.webview.remove_NavigationCompleted(t)
                    }
                    Registration::NewWindowRequested(t) => {
                        self.webview.remove_NewWindowRequested(t)
                    }
                    Registration::ProcessFailed(t) => self.webview.remove_ProcessFailed(t),
                    Registration::AudioPlaying(w, t) => w.remove_IsDocumentPlayingAudioChanged(t),
                    Registration::DownloadStarting(w, t) => w.remove_DownloadStarting(t),
                    Registration::AcceleratorKeyPressed(t) => {
                        self.controller.remove_AcceleratorKeyPressed(t)
                    }
                }
            };
            if let Err(e) = result {
                tracing::debug!(
                    "이벤트 핸들러 해제 실패(브라우저 프로세스 종료 후일 수 있음): {e}"
                );
            }
        }
        // SAFETY: 컨트롤러는 이 구조체만 소유한다. Close 후 WebView 는 더 이상 사용하지 않는다.
        if let Err(e) = unsafe { self.controller.Close() } {
            tracing::warn!("WebView2 컨트롤러 Close 실패: {e}");
        }
    }
}

fn map_failure(kind: COREWEBVIEW2_PROCESS_FAILED_KIND) -> ProcessFailure {
    if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED {
        ProcessFailure::BrowserExited
    } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
        ProcessFailure::RenderExited
    } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED {
        ProcessFailure::FrameRenderExited
    } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE {
        ProcessFailure::RenderUnresponsive
    } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED {
        ProcessFailure::GpuExited
    } else {
        ProcessFailure::Other(kind.0)
    }
}

/// 내비게이션 오류 상태 설명. 사용자가 취소한 경우(다른 곳으로 이동 등)는 오류가 아니므로 `None`.
pub fn describe_web_error(status: i32) -> Option<&'static str> {
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    let s = COREWEBVIEW2_WEB_ERROR_STATUS(status);
    let text = if s == COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED {
        return None;
    } else if s == COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED {
        "호스트 이름을 찾을 수 없습니다"
    } else if s == COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT
        || s == COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE
    {
        "서버에 연결할 수 없습니다"
    } else if s == COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT {
        "연결 시간이 초과되었습니다"
    } else if s == COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED
        || s == COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET
        || s == COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED
    {
        "연결이 끊어졌습니다"
    } else if s == COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT
        || s == COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED
        || s == COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID
        || s == COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED
        || s == COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS
    {
        "인증서 오류"
    } else if s == COREWEBVIEW2_WEB_ERROR_STATUS_ERROR_HTTP_INVALID_SERVER_RESPONSE {
        "서버 응답이 올바르지 않습니다"
    } else if s == COREWEBVIEW2_WEB_ERROR_STATUS_REDIRECT_FAILED {
        "리디렉션에 실패했습니다"
    } else if s == COREWEBVIEW2_WEB_ERROR_STATUS_VALID_AUTHENTICATION_CREDENTIALS_REQUIRED
        || s == COREWEBVIEW2_WEB_ERROR_STATUS_VALID_PROXY_AUTHENTICATION_REQUIRED
    {
        "인증이 필요합니다"
    } else {
        "페이지를 불러오지 못했습니다"
    };
    Some(text)
}
