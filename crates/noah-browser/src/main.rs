//! NOAHSOFT Browser 실행 파일.

// 릴리스 빌드는 콘솔 창 없이 실행한다. 디버그 빌드는 콘솔을 유지해 진단을 쉽게 한다.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg_attr(not(windows), allow(dead_code))]
mod commands;
#[cfg_attr(not(windows), allow(dead_code))]
mod logging;
#[cfg(windows)]
mod win;

#[cfg(windows)]
fn main() {
    std::process::exit(win::run());
}

#[cfg(not(windows))]
fn main() {
    eprintln!(
        "NOAHSOFT Browser 는 Windows 10/11 및 Windows Server 에서만 실행됩니다 \
         (Microsoft Edge WebView2 Runtime 필요)."
    );
    std::process::exit(1);
}
