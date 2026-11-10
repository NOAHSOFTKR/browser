use std::fmt;

/// 엔진 어댑터 오류.
#[derive(Debug, Clone)]
pub enum EngineError {
    /// Windows/COM 호출 실패.
    Windows(windows::core::Error),
    /// WebView2 Runtime 이 설치되어 있지 않음.
    RuntimeNotFound,
    /// 비동기 작업이 결과 없이 완료됨.
    NullResult(&'static str),
    /// 설치된 WebView2 Runtime 이 해당 기능을 지원하지 않음.
    Unsupported(&'static str),
}

pub type Result<T> = std::result::Result<T, EngineError>;

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EngineError::Windows(e) => write!(f, "{} (HRESULT 0x{:08X})", e.message(), e.code().0),
            EngineError::RuntimeNotFound => f.write_str(
                "Microsoft Edge WebView2 Runtime 을 찾을 수 없습니다. \
                 https://developer.microsoft.com/microsoft-edge/webview2/ 에서 \
                 Evergreen Runtime 을 설치해 주세요.",
            ),
            EngineError::NullResult(what) => write!(f, "{what}: 결과가 비어 있습니다"),
            EngineError::Unsupported(what) => {
                write!(
                    f,
                    "설치된 WebView2 Runtime 이 {what} 기능을 지원하지 않습니다"
                )
            }
        }
    }
}

impl std::error::Error for EngineError {}

impl From<windows::core::Error> for EngineError {
    fn from(e: windows::core::Error) -> Self {
        EngineError::Windows(e)
    }
}

impl EngineError {
    /// 환경 생성 실패를 분류한다. 환경 생성에서 `HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND)` 는
    /// WebView2 Runtime 미설치를 뜻한다 (다른 API 에서는 의미가 다르므로 여기서만 해석한다).
    pub(crate) fn from_environment_creation(e: windows::core::Error) -> Self {
        const RUNTIME_MISSING: i32 = 0x8007_0002_u32 as i32;
        if e.code().0 == RUNTIME_MISSING {
            EngineError::RuntimeNotFound
        } else {
            EngineError::Windows(e)
        }
    }
}
