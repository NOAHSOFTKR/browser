use std::path::PathBuf;

use noah_core::memory::ProcessKind;
use webview2_com::{
    take_pwstr, CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler,
    Microsoft::Web::WebView2::Win32::{
        CreateCoreWebView2EnvironmentWithOptions, GetAvailableCoreWebView2BrowserVersionString,
        ICoreWebView2Environment, ICoreWebView2Environment8, ICoreWebView2EnvironmentOptions,
        COREWEBVIEW2_PROCESS_KIND, COREWEBVIEW2_PROCESS_KIND_BROWSER,
        COREWEBVIEW2_PROCESS_KIND_GPU, COREWEBVIEW2_PROCESS_KIND_RENDERER,
        COREWEBVIEW2_PROCESS_KIND_UTILITY,
    },
};
use windows::core::{Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::HWND;

use crate::error::{EngineError, Result};
use crate::tab::{TabCallbacks, WebViewTab};

/// WebView2 환경 설정.
#[derive(Debug, Clone)]
pub struct EnvironmentConfig {
    /// User Data Folder. 프로필별로 분리해야 쿠키/세션이 격리된다.
    pub user_data_folder: PathBuf,
    /// Chromium 추가 실행 인자. 검증되지 않은 플래그는 넣지 않는다 (기본값: 없음).
    /// 원격 디버깅 포트(`--remote-debugging-port`)는 로컬의 다른 프로세스가 세션을 탈취할 수 있으므로
    /// 사용하지 않는다. AI 제어는 프로세스 내부 CDP(`CallDevToolsProtocolMethod`)로 한다.
    pub additional_browser_arguments: Option<String>,
}

/// 설치된 WebView2 Runtime 버전.
pub fn runtime_version() -> Result<String> {
    let mut version = PWSTR::null();
    // SAFETY: `version` 은 CoTaskMem 으로 할당된 문자열을 받는 출력 포인터이며,
    // `take_pwstr` 가 복사 후 해제한다.
    unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) }
        .map_err(EngineError::from_environment_creation)?;
    let version = take_pwstr(version);
    if version.is_empty() {
        Err(EngineError::RuntimeNotFound)
    } else {
        Ok(version)
    }
}

/// 모든 탭이 공유하는 WebView2 환경 (브라우저 프로세스 1개 + User Data Folder 1개).
#[derive(Clone)]
pub struct Environment {
    inner: ICoreWebView2Environment,
}

impl Environment {
    /// 환경을 비동기로 생성한다. `done` 은 UI 스레드 메시지 루프에서 호출된다.
    /// 이 함수가 `Err` 를 반환하면 `done` 은 호출되지 않는다.
    pub fn create_async<F>(config: &EnvironmentConfig, done: F) -> Result<()>
    where
        F: FnOnce(Result<Environment>) + 'static,
    {
        let options = CoreWebView2EnvironmentOptions::default();
        if let Some(args) = &config.additional_browser_arguments {
            // SAFETY: 아직 COM 인터페이스로 넘기기 전이며 이 스레드만 접근한다.
            unsafe { options.set_additional_browser_arguments(args.clone()) };
        }
        let options: ICoreWebView2EnvironmentOptions = options.into();
        let user_data_folder = HSTRING::from(config.user_data_folder.as_os_str());

        let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
            move |result, environment| {
                let outcome = result
                    .map_err(EngineError::from_environment_creation)
                    .and_then(|()| {
                        environment.ok_or(EngineError::NullResult("CreateCoreWebView2Environment"))
                    })
                    .map(|inner| Environment { inner });
                done(outcome);
                Ok(())
            },
        ));

        // SAFETY: 모든 인자는 호출 동안 유효한 COM 객체/문자열이다.
        unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                &user_data_folder,
                &options,
                &handler,
            )
        }
        .map_err(EngineError::from_environment_creation)
    }

    /// `parent` 창의 자식으로 탭(WebView2 컨트롤러)을 비동기 생성한다.
    /// 이 함수가 `Err` 를 반환하면 `done` 은 호출되지 않는다.
    pub fn create_tab_async<F>(&self, parent: HWND, callbacks: TabCallbacks, done: F) -> Result<()>
    where
        F: FnOnce(Result<WebViewTab>) + 'static,
    {
        let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
            move |result, controller| {
                let outcome = result
                    .map_err(EngineError::from)
                    .and_then(|()| {
                        controller.ok_or(EngineError::NullResult("CreateCoreWebView2Controller"))
                    })
                    .and_then(|controller| WebViewTab::attach(controller, callbacks));
                done(outcome);
                Ok(())
            },
        ));
        // SAFETY: `parent` 는 호출자가 소유한 유효한 창 핸들이다.
        unsafe { self.inner.CreateCoreWebView2Controller(parent, &handler) }?;
        Ok(())
    }

    /// 이 환경에 속한 WebView2 프로세스 목록 (PID, 종류). 앱 프로세스는 포함되지 않는다.
    pub fn processes(&self) -> Result<Vec<(u32, ProcessKind)>> {
        let env8: ICoreWebView2Environment8 = self.inner.cast().map_err(|_| {
            EngineError::Unsupported("프로세스 정보 조회(ICoreWebView2Environment8)")
        })?;
        // SAFETY: 아래 호출은 모두 출력 포인터에 값을 쓰는 단순 COM getter 이다.
        unsafe {
            let collection = env8.GetProcessInfos()?;
            let mut count = 0u32;
            collection.Count(&mut count)?;
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count {
                let info = collection.GetValueAtIndex(i)?;
                let mut pid = 0i32;
                let mut kind = COREWEBVIEW2_PROCESS_KIND_BROWSER;
                info.ProcessId(&mut pid)?;
                info.Kind(&mut kind)?;
                if let Ok(pid) = u32::try_from(pid) {
                    out.push((pid, map_process_kind(kind)));
                }
            }
            Ok(out)
        }
    }
}

fn map_process_kind(kind: COREWEBVIEW2_PROCESS_KIND) -> ProcessKind {
    if kind == COREWEBVIEW2_PROCESS_KIND_BROWSER {
        ProcessKind::Browser
    } else if kind == COREWEBVIEW2_PROCESS_KIND_RENDERER {
        ProcessKind::Renderer
    } else if kind == COREWEBVIEW2_PROCESS_KIND_GPU {
        ProcessKind::Gpu
    } else if kind == COREWEBVIEW2_PROCESS_KIND_UTILITY {
        ProcessKind::Utility
    } else {
        ProcessKind::Other
    }
}
