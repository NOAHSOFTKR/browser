//! 프로필 이름 검증과 데이터 경로 계산.
//!
//! 모든 사용자 데이터는 `<LocalAppData>\NOAHSOFT\Browser` 아래에 둔다.
//! WebView2 의 User Data Folder(UDF)는 프로필마다 분리하여 쿠키/세션을 격리한다.
//! 기본값(실행 파일 옆 폴더)은 Program Files 등 쓰기 불가 위치일 수 있고
//! 다른 사용자와 공유될 위험이 있으므로 사용하지 않는다.

use std::fmt;
use std::path::{Path, PathBuf};

pub const DEFAULT_PROFILE: &str = "Default";
const VENDOR_DIR: &str = "NOAHSOFT";
const PRODUCT_DIR: &str = "Browser";
const MAX_PROFILE_NAME: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileError {
    /// 이름이 비었거나 너무 김.
    InvalidLength,
    /// 허용되지 않은 문자 (경로 조작 방지를 위해 영숫자, `-`, `_` 만 허용).
    InvalidCharacter(char),
    /// Windows 예약 장치 이름 (CON, NUL 등).
    Reserved,
    /// 기준 디렉터리가 절대 경로가 아님.
    BaseNotAbsolute,
}

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProfileError::InvalidLength => {
                write!(f, "프로필 이름은 1~{MAX_PROFILE_NAME}자여야 합니다")
            }
            ProfileError::InvalidCharacter(c) => {
                write!(f, "프로필 이름에 사용할 수 없는 문자: {c:?}")
            }
            ProfileError::Reserved => {
                f.write_str("Windows 예약 이름은 프로필 이름으로 쓸 수 없습니다")
            }
            ProfileError::BaseNotAbsolute => f.write_str("데이터 기준 경로가 절대 경로가 아닙니다"),
        }
    }
}

impl std::error::Error for ProfileError {}

pub fn validate_profile_name(name: &str) -> Result<(), ProfileError> {
    if name.is_empty() || name.len() > MAX_PROFILE_NAME {
        return Err(ProfileError::InvalidLength);
    }
    if let Some(c) = name
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || *c == '-' || *c == '_'))
    {
        return Err(ProfileError::InvalidCharacter(c));
    }
    const RESERVED: [&str; 4] = ["CON", "PRN", "AUX", "NUL"];
    let upper = name.to_ascii_uppercase();
    let is_com_lpt = (upper.starts_with("COM") || upper.starts_with("LPT"))
        && upper.len() == 4
        && upper.as_bytes()[3].is_ascii_digit();
    if RESERVED.contains(&upper.as_str()) || is_com_lpt {
        return Err(ProfileError::Reserved);
    }
    Ok(())
}

/// 애플리케이션 데이터 루트: `<base>\NOAHSOFT\Browser`.
pub fn app_data_dir(local_app_data: &Path) -> Result<PathBuf, ProfileError> {
    if !local_app_data.is_absolute() {
        return Err(ProfileError::BaseNotAbsolute);
    }
    Ok(local_app_data.join(VENDOR_DIR).join(PRODUCT_DIR))
}

/// 프로필 디렉터리: `<base>\NOAHSOFT\Browser\Profiles\<name>`.
pub fn profile_dir(local_app_data: &Path, name: &str) -> Result<PathBuf, ProfileError> {
    validate_profile_name(name)?;
    Ok(app_data_dir(local_app_data)?.join("Profiles").join(name))
}

/// WebView2 User Data Folder: `<profile>\WebView2`.
pub fn webview2_user_data_dir(local_app_data: &Path, name: &str) -> Result<PathBuf, ProfileError> {
    Ok(profile_dir(local_app_data, name)?.join("WebView2"))
}

/// 마지막 세션(열린 탭 목록) 파일: `<profile>\session.txt`.
pub fn session_file(local_app_data: &Path, name: &str) -> Result<PathBuf, ProfileError> {
    Ok(profile_dir(local_app_data, name)?.join("session.txt"))
}

/// 로그 디렉터리: `<base>\NOAHSOFT\Browser\logs`.
pub fn log_dir(local_app_data: &Path) -> Result<PathBuf, ProfileError> {
    Ok(app_data_dir(local_app_data)?.join("logs"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(r"C:\Users\u\AppData\Local")
        } else {
            PathBuf::from("/home/u/.local/share")
        }
    }

    #[test]
    fn valid_names() {
        for n in ["Default", "work-1", "AI_agent", "a"] {
            assert_eq!(validate_profile_name(n), Ok(()), "{n}");
        }
    }

    #[test]
    fn rejects_traversal_and_separators() {
        assert_eq!(
            validate_profile_name(".."),
            Err(ProfileError::InvalidCharacter('.'))
        );
        assert_eq!(
            validate_profile_name("a/b"),
            Err(ProfileError::InvalidCharacter('/'))
        );
        assert_eq!(
            validate_profile_name(r"a\b"),
            Err(ProfileError::InvalidCharacter('\\'))
        );
        assert_eq!(
            validate_profile_name("C:"),
            Err(ProfileError::InvalidCharacter(':'))
        );
        assert_eq!(
            validate_profile_name("a b"),
            Err(ProfileError::InvalidCharacter(' '))
        );
        assert_eq!(
            validate_profile_name("프로필"),
            Err(ProfileError::InvalidCharacter('프'))
        );
        assert_eq!(validate_profile_name(""), Err(ProfileError::InvalidLength));
        assert_eq!(
            validate_profile_name(&"a".repeat(65)),
            Err(ProfileError::InvalidLength)
        );
    }

    #[test]
    fn rejects_reserved_device_names() {
        for n in ["CON", "nul", "Com1", "LPT9", "aux"] {
            assert_eq!(validate_profile_name(n), Err(ProfileError::Reserved), "{n}");
        }
        assert_eq!(validate_profile_name("COM10"), Ok(()));
        assert_eq!(validate_profile_name("console"), Ok(()));
    }

    #[test]
    fn paths_are_nested_under_base() {
        let b = base();
        let udf = webview2_user_data_dir(&b, DEFAULT_PROFILE).unwrap();
        assert!(udf.starts_with(&b));
        assert!(udf.ends_with(Path::new("NOAHSOFT/Browser/Profiles/Default/WebView2")));
        assert!(log_dir(&b)
            .unwrap()
            .ends_with(Path::new("NOAHSOFT/Browser/logs")));
    }

    #[test]
    fn relative_base_rejected() {
        assert_eq!(
            profile_dir(Path::new("relative"), DEFAULT_PROFILE),
            Err(ProfileError::BaseNotAbsolute)
        );
    }
}
