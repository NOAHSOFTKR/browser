//! MSVC 타깃에서 Common Controls v6 의존성을 실행 파일 매니페스트에 포함한다.
//! (탭/상태 표시줄/버튼이 시스템 비주얼 스타일로 그려지고 EM_SETCUEBANNER 가 동작한다.)
//! 별도 리소스 컴파일러나 빌드 의존성 없이 링커 옵션만 사용한다.
//! GNU 타깃에서는 생략되며, 이 경우 컨트롤은 클래식 스타일로 그려진다 (기능은 동일).

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.contains("windows") && target.contains("msvc") {
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bins=/MANIFESTDEPENDENCY:type='win32' \
             name='Microsoft.Windows.Common-Controls' version='6.0.0.0' \
             processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
        );
    }
}
