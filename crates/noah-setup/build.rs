//! 설치 프로그램에 넣을 브라우저 실행 파일(payload)을 준비한다.
//!
//! `NOAH_SETUP_PAYLOAD` 에 `noah-browser.exe` 경로를 주면 그 파일을 `OUT_DIR/payload.bin` 으로 복사해
//! `include_bytes!` 로 넣는다. 주지 않으면 빈 payload 로 빌드된다 (clippy/테스트용. 실행하면 오류를 알린다).
//! 보통은 `scripts/build-installer.ps1` 이 브라우저를 먼저 빌드한 뒤 이 값을 채워 호출한다.
//!
//! MSVC 타깃에서는 `asInvoker` 매니페스트를 넣는다. 이름에 "setup" 이 들어간 실행 파일은
//! 매니페스트가 없으면 Windows 가 설치 프로그램으로 추정해 관리자 권한(UAC)을 요구하기 때문이다.
//! 이 설치 프로그램은 사용자 폴더에만 쓰므로 관리자 권한이 필요 없다.

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=NOAH_SETUP_PAYLOAD");

    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let target = out_dir.join("payload.bin");
    let payload = match std::env::var_os("NOAH_SETUP_PAYLOAD").filter(|v| !v.is_empty()) {
        Some(source) => {
            let source = PathBuf::from(source);
            println!("cargo:rerun-if-changed={}", source.display());
            std::fs::read(&source).unwrap_or_else(|e| {
                panic!(
                    "NOAH_SETUP_PAYLOAD ({}) 를 읽을 수 없습니다: {e}",
                    source.display()
                )
            })
        }
        None => Vec::new(),
    };
    // 내용이 같으면 다시 쓰지 않는다 (수정 시각이 바뀌어 불필요하게 다시 컴파일되지 않게).
    if std::fs::read(&target).ok().as_deref() != Some(payload.as_slice()) {
        std::fs::write(&target, &payload).expect("payload.bin 쓰기");
    }

    let target_triple = std::env::var("TARGET").unwrap_or_default();
    if target_triple.contains("windows") && target_triple.contains("msvc") {
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTUAC:level='asInvoker'");
    }
}
