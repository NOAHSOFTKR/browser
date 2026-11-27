//! Microsoft Edge WebView2 엔진 어댑터.
//!
//! Core([`noah_core`])는 이 크레이트를 알지 못한다. 앱 계층이 Core 의 결정
//! ([`noah_core::EngineAction`])을 이 어댑터 호출로 옮긴다. COM 타입은 이 크레이트 밖으로
//! 노출하지 않으며, Windows HWND 만 예외적으로 받는다 (WebView2 컨트롤러의 부모 창).
//!
//! ## 스레딩
//! WebView2 는 STA(단일 스레드 아파트)에서 생성한 UI 스레드에서만 호출해야 한다.
//! 이 크레이트의 타입은 `Send`/`Sync` 가 아니며, 모든 콜백은 UI 스레드의 메시지 루프에서 호출된다.
//!
//! ## 자원 수명
//! - [`Environment`] 하나를 모든 탭이 공유한다 (같은 브라우저 프로세스, 같은 User Data Folder).
//!   단, 렌더러 프로세스는 사이트 격리 정책에 따라 사이트마다 분리될 수 있으므로
//!   환경 공유가 렌더러 프로세스 공유를 보장하지는 않는다.
//! - [`WebViewTab`] 을 drop 하면 등록한 모든 이벤트 핸들러를 해제(`remove_*`)한 뒤
//!   컨트롤러를 `Close()` 한다. 핸들러 클로저는 WebView 를 캡처하지 않으므로 순환 참조가 없다.

#![cfg(windows)]

mod environment;
mod error;
mod process;
mod tab;

pub use environment::{runtime_version, Environment, EnvironmentConfig};
pub use error::{EngineError, Result};
pub use process::{own_process_sample, process_sample};
pub use tab::{
    describe_web_error, ColorScheme, EngineEvent, ProcessFailure, TabCallbacks, WebViewTab,
};

/// 엔진 좌표계의 사각형 (부모 창 클라이언트 좌표, 물리 픽셀).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Bounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}
