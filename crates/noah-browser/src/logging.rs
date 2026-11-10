//! tracing 기반 로깅. 로그는 `<LocalAppData>\NOAHSOFT\Browser\logs\noah-browser.log` 에 쓴다.
//! GUI 서브시스템 실행 파일에는 콘솔이 없으므로 파일이 기본 출력이다.
//! 로그 수준은 환경 변수 `NOAH_LOG` (error|warn|info|debug|trace, 기본 info)로 정한다.

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tracing::Level;

const LOG_FILE: &str = "noah-browser.log";
/// 이 크기를 넘으면 시작 시 `.old` 로 교체한다 (무한 증가 방지).
const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

fn level_from_env() -> Level {
    match std::env::var("NOAH_LOG")
        .map(|v| v.to_ascii_lowercase())
        .as_deref()
    {
        Ok("error") => Level::ERROR,
        Ok("warn") => Level::WARN,
        Ok("debug") => Level::DEBUG,
        Ok("trace") => Level::TRACE,
        _ => Level::INFO,
    }
}

/// 로깅을 초기화하고 로그 파일 경로를 돌려준다. 파일을 열 수 없으면 stderr 로 쓴다.
pub fn init(log_dir: Option<&Path>) -> Option<PathBuf> {
    let level = level_from_env();
    let file = log_dir.and_then(|dir| {
        fs::create_dir_all(dir).ok()?;
        let path = dir.join(LOG_FILE);
        if fs::metadata(&path)
            .map(|m| m.len() > MAX_LOG_BYTES)
            .unwrap_or(false)
        {
            let _ = fs::rename(&path, dir.join(format!("{LOG_FILE}.old")));
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok()?;
        Some((file, path))
    });

    let builder = tracing_subscriber::fmt()
        .with_max_level(level)
        .with_ansi(false);
    match file {
        Some((file, path)) => {
            let _ = builder.with_writer(Mutex::new(file)).try_init();
            Some(path)
        }
        None => {
            let _ = builder.with_writer(std::io::stderr).try_init();
            None
        }
    }
}

/// 패닉을 로그에 남긴다. 릴리스 빌드는 `panic = "abort"` 이므로 로그가 유일한 단서다.
pub fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!("패닉: {info}");
        default_hook(info);
    }));
}
