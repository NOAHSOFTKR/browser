//! 플랫폼과 무관한 부분: 명령줄 해석, 설치 경로, 제거 정보 값. 단위 테스트 대상.

use std::path::{Path, PathBuf};

pub const PRODUCT: &str = "NOAHSOFT Browser";
pub const PUBLISHER: &str = "NOAHSOFT";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// 설치 폴더 안의 브라우저 실행 파일 이름.
pub const BROWSER_EXE: &str = "noah-browser.exe";
/// 설치 폴더에 남겨 두는 제거 프로그램 (이 설치 프로그램의 사본).
pub const UNINSTALL_EXE: &str = "uninstall.exe";
/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall` 아래의 키 이름.
pub const UNINSTALL_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\NOAHSOFT Browser";
/// Microsoft Edge WebView2 Evergreen 부트스트래퍼 (Microsoft 공식 고정 링크).
pub const WEBVIEW2_BOOTSTRAPPER_URL: &str = "https://go.microsoft.com/fwlink/p/?LinkId=2124703";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Install,
    Uninstall,
}

/// 명령줄 인자.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Args {
    pub mode: Mode,
    /// `--quiet`: 대화상자 없이 진행한다. 결과는 종료 코드로만 알린다 (0 = 성공).
    pub quiet: bool,
    /// `--dir <경로>`: 설치 위치 (절대 경로).
    pub dir: Option<PathBuf>,
    /// `--no-launch`: 설치 후 브라우저를 실행하지 않는다.
    pub no_launch: bool,
    /// `--skip-webview2`: WebView2 Runtime 확인/설치를 건너뛴다 (오프라인 배포 등).
    pub skip_webview2: bool,
    /// 내부용: 임시 폴더로 복사된 제거 프로그램이, 이 프로세스(원래 제거 프로그램)가 끝나기를 기다린다.
    pub wait_pid: Option<u32>,
}

impl Args {
    pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Self, String> {
        let mut parsed = Self::default();
        let mut iter = args.into_iter();
        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "--uninstall" => parsed.mode = Mode::Uninstall,
                "--quiet" => parsed.quiet = true,
                "--no-launch" => parsed.no_launch = true,
                "--skip-webview2" => parsed.skip_webview2 = true,
                "--dir" => {
                    let value = iter.next().ok_or("--dir 다음에 설치 경로가 필요합니다")?;
                    let path = PathBuf::from(value);
                    if !path.is_absolute() {
                        return Err(format!("--dir 은 절대 경로여야 합니다: {}", path.display()));
                    }
                    parsed.dir = Some(path);
                }
                "--wait-pid" => {
                    let value = iter
                        .next()
                        .ok_or("--wait-pid 다음에 프로세스 ID 가 필요합니다")?;
                    let pid = value
                        .parse()
                        .map_err(|_| format!("잘못된 프로세스 ID: {value}"))?;
                    parsed.wait_pid = Some(pid);
                }
                other => return Err(format!("알 수 없는 옵션: {other}\n\n{}", usage())),
            }
        }
        Ok(parsed)
    }
}

pub fn usage() -> String {
    format!(
        "사용법: noah-browser-setup.exe [--quiet] [--dir <경로>] [--no-launch] [--skip-webview2]\n\
         \x20      noah-browser-setup.exe --uninstall [--quiet] [--dir <경로>]\n\n\
         기본 설치 위치: %LOCALAPPDATA%\\Programs\\{PRODUCT}"
    )
}

/// 기본 설치 위치 (`%LOCALAPPDATA%\Programs\NOAHSOFT Browser`).
pub fn default_install_dir(local_app_data: &Path) -> PathBuf {
    local_app_data.join("Programs").join(PRODUCT)
}

/// `path` 가 `dir` 안(같은 경로 포함)에 있는가. Windows 경로는 대소문자를 구분하지 않는다.
pub fn is_within(path: &Path, dir: &Path) -> bool {
    let normalize = |p: &Path| {
        p.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    };
    let (path, dir) = (normalize(path), normalize(dir));
    path == dir || path.starts_with(&format!("{dir}\\"))
}

/// 레지스트리 값.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegValue {
    Str(String),
    Dword(u32),
}

/// "앱 및 기능" 에 표시할 제거 정보.
pub fn uninstall_entry(install_dir: &Path, installed_bytes: u64) -> Vec<(&'static str, RegValue)> {
    let dir = install_dir.display().to_string();
    let exe = install_dir.join(BROWSER_EXE).display().to_string();
    let uninstaller = install_dir.join(UNINSTALL_EXE).display().to_string();
    let size_kb = u32::try_from(installed_bytes.div_ceil(1024)).unwrap_or(u32::MAX);
    vec![
        ("DisplayName", RegValue::Str(PRODUCT.to_owned())),
        ("DisplayVersion", RegValue::Str(VERSION.to_owned())),
        ("Publisher", RegValue::Str(PUBLISHER.to_owned())),
        ("InstallLocation", RegValue::Str(dir)),
        ("DisplayIcon", RegValue::Str(format!("\"{exe}\",0"))),
        (
            "UninstallString",
            RegValue::Str(format!("\"{uninstaller}\" --uninstall")),
        ),
        (
            "QuietUninstallString",
            RegValue::Str(format!("\"{uninstaller}\" --uninstall --quiet")),
        ),
        ("EstimatedSize", RegValue::Dword(size_kb)),
        ("NoModify", RegValue::Dword(1)),
        ("NoRepair", RegValue::Dword(1)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Args, String> {
        Args::parse(args.iter().map(|s| (*s).to_owned()))
    }

    #[test]
    fn default_is_interactive_install() {
        assert_eq!(parse(&[]).unwrap(), Args::default());
        assert_eq!(Args::default().mode, Mode::Install);
    }

    #[test]
    fn parses_options() {
        #[cfg(windows)]
        let dir = r"C:\Apps\Noah";
        #[cfg(not(windows))]
        let dir = "/opt/noah";
        let args = parse(&[
            "--uninstall",
            "--quiet",
            "--dir",
            dir,
            "--no-launch",
            "--skip-webview2",
            "--wait-pid",
            "42",
        ])
        .unwrap();
        assert_eq!(args.mode, Mode::Uninstall);
        assert!(args.quiet && args.no_launch && args.skip_webview2);
        assert_eq!(args.dir, Some(PathBuf::from(dir)));
        assert_eq!(args.wait_pid, Some(42));
    }

    #[test]
    fn rejects_bad_options() {
        assert!(parse(&["--dir"]).is_err());
        assert!(parse(&["--dir", "relative\\path"]).is_err());
        assert!(parse(&["--wait-pid", "x"]).is_err());
        assert!(parse(&["/S"]).is_err());
    }

    #[test]
    fn install_dir_under_programs() {
        let dir = default_install_dir(Path::new("C:\\Users\\a\\AppData\\Local"));
        assert!(dir.ends_with(Path::new("Programs").join(PRODUCT)));
    }

    #[test]
    fn within_is_case_insensitive_and_prefix_safe() {
        let dir = Path::new(r"C:\Users\a\Programs\NOAHSOFT Browser");
        assert!(is_within(
            Path::new(r"c:\users\A\programs\noahsoft browser\uninstall.exe"),
            dir
        ));
        assert!(is_within(dir, dir));
        assert!(!is_within(
            Path::new(r"C:\Users\a\Programs\NOAHSOFT Browser2\uninstall.exe"),
            dir
        ));
        assert!(!is_within(Path::new(r"C:\Temp\uninstall.exe"), dir));
    }

    #[test]
    fn uninstall_entry_quotes_paths() {
        let dir = Path::new(r"C:\Users\a b\Programs\NOAHSOFT Browser");
        let entry = uninstall_entry(dir, 2048 + 1);
        let get = |name: &str| {
            entry
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| v.clone())
        };
        let Some(RegValue::Str(uninstall)) = get("UninstallString") else {
            panic!("UninstallString 없음");
        };
        assert!(uninstall.starts_with('"'));
        assert!(uninstall.ends_with("\" --uninstall"));
        assert_eq!(get("EstimatedSize"), Some(RegValue::Dword(3)));
        assert_eq!(get("DisplayName"), Some(RegValue::Str(PRODUCT.to_owned())));
    }
}
