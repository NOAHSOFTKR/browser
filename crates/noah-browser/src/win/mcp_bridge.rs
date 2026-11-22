//! MCP stdio 서버 스레드와 UI 스레드 사이의 다리.
//!
//! MCP 스레드는 stdin 을 블로킹으로 읽고, 도구 호출마다 [`McpCall`] 을 채널에 넣은 뒤
//! `WM_APP_MCP` 로 UI 스레드를 깨우고 응답을 기다린다. 탭과 WebView2 는 UI 스레드에서만 만진다.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use noah_mcp::{Config, Host, Reply, Request};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::WM_APP_MCP;

/// MCP 스레드가 UI 스레드의 응답을 기다리는 최대 시간.
/// UI 쪽 대기 제한(`app::mcp::UI_TIMEOUT`)보다 길어야 UI 가 먼저 구체적인 오류를 돌려준다.
const CALL_TIMEOUT: Duration = Duration::from_secs(45);

pub type McpResult = Result<Reply, String>;

pub struct McpCall {
    pub request: Request,
    pub reply: Sender<McpResult>,
}

struct UiHost {
    calls: Sender<McpCall>,
    /// 메인 창 핸들 (`HWND` 는 `Send` 가 아니므로 정수로 보관한다).
    hwnd: isize,
}

impl Host for UiHost {
    fn call(&self, request: Request) -> McpResult {
        let (reply, result) = mpsc::channel();
        self.calls
            .send(McpCall { request, reply })
            .map_err(|_| "The browser is shutting down".to_owned())?;
        // SAFETY: PostMessageW 는 다른 스레드에서 호출할 수 있다. 창이 이미 파괴되었으면 실패한다.
        unsafe {
            PostMessageW(
                Some(HWND(self.hwnd as *mut _)),
                WM_APP_MCP,
                WPARAM(0),
                LPARAM(0),
            )
        }
        .map_err(|_| "The browser window is closed".to_owned())?;
        match result.recv_timeout(CALL_TIMEOUT) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => Err("Timed out waiting for the browser".to_owned()),
            Err(RecvTimeoutError::Disconnected) => {
                Err("The browser dropped the request (it may be shutting down)".to_owned())
            }
        }
    }
}

/// stdin/stdout 으로 MCP 서버를 돌리는 스레드를 시작하고, UI 스레드가 읽을 호출 채널을 돌려준다.
pub fn start(hwnd: HWND, config: Config) -> std::io::Result<Receiver<McpCall>> {
    let (calls, receiver) = mpsc::channel();
    let host = UiHost {
        calls,
        hwnd: hwnd.0 as isize,
    };
    std::thread::Builder::new()
        .name("mcp-stdio".to_owned())
        .spawn(move || {
            let stdin = std::io::stdin();
            let stdout = std::io::stdout();
            match noah_mcp::serve(stdin.lock(), stdout.lock(), &host, config) {
                Ok(()) => tracing::info!("MCP 클라이언트 연결 종료 (입력 끝)"),
                Err(e) => tracing::warn!("MCP 서버 종료: {e}"),
            }
        })?;
    Ok(receiver)
}
