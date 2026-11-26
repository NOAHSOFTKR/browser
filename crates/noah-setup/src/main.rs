//! NOAHSOFT Browser 설치 프로그램 (`noah-browser-setup.exe`).
//!
//! 관리자 권한 없이 현재 사용자에게만 설치한다.
//! - 설치 위치: `%LOCALAPPDATA%\Programs\NOAHSOFT Browser` (`--dir` 로 변경)
//! - 시작 메뉴 바로 가기, "앱 및 기능"(설정 > 앱) 제거 항목 등록
//! - Microsoft Edge WebView2 Runtime 이 없으면 Microsoft 의 Evergreen 부트스트래퍼를 내려받아
//!   서명을 확인한 뒤 실행한다.
//!
//! 사용자 데이터(`%LOCALAPPDATA%\NOAHSOFT\Browser`)는 설치/제거가 건드리지 않는다.

// 콘솔 창 없이 대화상자로만 안내한다 (디버그 빌드는 진단용 콘솔 유지).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg_attr(not(windows), allow(dead_code))]
mod cli;
#[cfg(windows)]
mod win;

#[cfg(windows)]
fn main() {
    std::process::exit(win::run());
}

#[cfg(not(windows))]
fn main() {
    eprintln!("NOAHSOFT Browser 설치 프로그램은 Windows 에서만 실행됩니다.");
    std::process::exit(1);
}
