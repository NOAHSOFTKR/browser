//! Windows 설치/제거 동작.

use std::ffi::c_void;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use windows::core::{w, Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::Security::WinTrust::{
    WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0,
    WINTRUST_FILE_INFO, WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE,
    WTD_STATEACTION_VERIFY, WTD_UI_NONE,
};
use windows::Win32::System::Com::Urlmon::URLDownloadToFileW;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Shell::{
    FOLDERID_LocalAppData, FOLDERID_Programs, IShellLinkW, SHGetKnownFolderPath, ShellLink,
    KF_FLAG_DEFAULT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_OK,
    MB_YESNO, MESSAGEBOX_STYLE,
};

use crate::cli::{self, Args, Mode, RegValue, BROWSER_EXE, PRODUCT, UNINSTALL_EXE};

/// 빌드 시 넣은 `noah-browser.exe` (build.rs 참고). 비어 있으면 payload 없이 빌드된 것이다.
static PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.bin"));

/// 프로세스 종료 코드.
const EXIT_OK: i32 = 0;
const EXIT_FAILED: i32 = 1;
const EXIT_CANCELLED: i32 = 2;

pub fn run() -> i32 {
    // SAFETY: 프로세스 시작 시 창을 만들기 전에 한 번 호출한다. 실패해도 대화상자가 흐릿할 뿐이다.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };

    let args = match Args::parse(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(message) => {
            message_box(&message, MB_OK | MB_ICONERROR);
            return EXIT_FAILED;
        }
    };
    // SAFETY: 이 스레드에서 한 번 초기화하고 끝날 때 해제한다 (바로 가기/다운로드에 COM 사용).
    if unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_err() {
        report(&args, "COM 을 초기화할 수 없습니다.", MB_ICONERROR);
        return EXIT_FAILED;
    }
    remove_stale_temp_uninstallers();
    let code = match args.mode {
        Mode::Install => install(&args),
        Mode::Uninstall => uninstall(&args),
    };
    // SAFETY: 위의 성공한 CoInitializeEx 와 짝을 이룬다. 만든 COM 객체는 모두 해제된 뒤다.
    unsafe { CoUninitialize() };
    code
}

// ── 설치 ────────────────────────────────────────────────────────────────

fn install(args: &Args) -> i32 {
    if PAYLOAD.is_empty() {
        report(
            args,
            "이 설치 프로그램에는 브라우저 실행 파일이 들어 있지 않습니다.\n\
             scripts\\build-installer.ps1 로 다시 빌드해 주세요.",
            MB_ICONERROR,
        );
        return EXIT_FAILED;
    }
    let dir = match install_dir(args) {
        Ok(dir) => dir,
        Err(message) => {
            report(args, &message, MB_ICONERROR);
            return EXIT_FAILED;
        }
    };
    if !args.quiet
        && !ask(&format!(
            "{PRODUCT} {}을(를) 설치합니다.\n\n설치 위치: {}\n\n계속할까요?",
            cli::VERSION,
            dir.display()
        ))
    {
        return EXIT_CANCELLED;
    }

    let runtime_note = if args.skip_webview2 {
        None
    } else {
        ensure_webview2(args)
    };

    match install_files(&dir) {
        Ok(()) => {}
        Err(message) => {
            report(
                args,
                &format!("설치하지 못했습니다.\n\n{message}"),
                MB_ICONERROR,
            );
            return EXIT_FAILED;
        }
    }
    let exe = dir.join(BROWSER_EXE);
    let mut warnings = Vec::new();
    if let Some(note) = runtime_note {
        warnings.push(note);
    }
    if let Err(e) = create_start_menu_shortcut(&exe, &dir) {
        warnings.push(format!("시작 메뉴 바로 가기를 만들지 못했습니다: {e}"));
    }
    // 브라우저 + 제거 프로그램(이 설치 프로그램의 사본)
    let installed_bytes = [exe.clone(), dir.join(UNINSTALL_EXE)]
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .sum();
    if let Err(e) = register_uninstall(&dir, installed_bytes) {
        warnings.push(format!("'앱 및 기능' 에 등록하지 못했습니다: {e}"));
    }

    if args.quiet {
        return EXIT_OK;
    }
    let mut message = format!("{PRODUCT} 설치를 마쳤습니다.\n\n{}", exe.display());
    for warning in &warnings {
        message.push_str("\n\n주의: ");
        message.push_str(warning);
    }
    if args.no_launch {
        message_box(&message, MB_OK | MB_ICONINFORMATION);
    } else if ask(&format!("{message}\n\n지금 실행할까요?")) {
        if let Err(e) = Command::new(&exe).current_dir(&dir).spawn() {
            message_box(
                &format!("브라우저를 실행하지 못했습니다: {e}"),
                MB_OK | MB_ICONWARNING,
            );
        }
    }
    EXIT_OK
}

fn install_dir(args: &Args) -> Result<PathBuf, String> {
    if let Some(dir) = &args.dir {
        return Ok(dir.clone());
    }
    known_folder(&FOLDERID_LocalAppData)
        .map(|base| cli::default_install_dir(&base))
        .ok_or_else(|| {
            "LocalAppData 경로를 확인할 수 없습니다. --dir 로 설치 위치를 지정해 주세요.".to_owned()
        })
}

fn install_files(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("폴더를 만들 수 없습니다 ({}): {e}", dir.display()))?;
    let exe = dir.join(BROWSER_EXE);
    std::fs::write(&exe, PAYLOAD).map_err(|e| describe_write_error(&exe, &e))?;

    let uninstaller = dir.join(UNINSTALL_EXE);
    let me = std::env::current_exe().map_err(|e| format!("설치 프로그램 경로 확인 실패: {e}"))?;
    if !same_file(&me, &uninstaller) {
        std::fs::copy(&me, &uninstaller).map_err(|e| describe_write_error(&uninstaller, &e))?;
    }
    Ok(())
}

fn describe_write_error(path: &Path, e: &io::Error) -> String {
    // ERROR_SHARING_VIOLATION(32), ERROR_ACCESS_DENIED(5): 실행 중인 파일은 덮어쓸 수 없다.
    if matches!(e.raw_os_error(), Some(32) | Some(5)) {
        format!(
            "{} 을(를) 쓸 수 없습니다. {PRODUCT} 가 실행 중이면 모두 닫은 뒤 다시 시도해 주세요. ({e})",
            path.display()
        )
    } else {
        format!("{} 을(를) 쓸 수 없습니다: {e}", path.display())
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn start_menu_shortcut() -> Option<PathBuf> {
    known_folder(&FOLDERID_Programs).map(|dir| dir.join(format!("{PRODUCT}.lnk")))
}

fn create_start_menu_shortcut(exe: &Path, dir: &Path) -> windows::core::Result<()> {
    let Some(link_path) = start_menu_shortcut() else {
        return Err(windows::core::Error::from_thread());
    };
    // SAFETY: STA 로 초기화된 스레드에서 Shell 의 IShellLink 를 만들어 저장한다. 문자열은 호출 동안 유효하다.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(exe.as_os_str()))?;
        link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()))?;
        link.SetDescription(w!("빠르고 가벼운 웹 브라우저"))?;
        link.SetIconLocation(&HSTRING::from(exe.as_os_str()), 0)?;
        let file: IPersistFile = link.cast()?;
        file.Save(&HSTRING::from(link_path.as_os_str()), true)?;
    }
    Ok(())
}

fn register_uninstall(dir: &Path, installed_bytes: u64) -> windows::core::Result<()> {
    let mut key = HKEY::default();
    // SAFETY: HKCU 아래에 키를 만들고, 받은 핸들은 아래에서 닫는다.
    unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(cli::UNINSTALL_KEY),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        )
        .ok()?;
    }
    let result = cli::uninstall_entry(dir, installed_bytes)
        .into_iter()
        .try_for_each(|(name, value)| set_reg_value(key, name, &value));
    // SAFETY: 위에서 연 키.
    unsafe {
        let _ = RegCloseKey(key);
    }
    result
}

fn set_reg_value(key: HKEY, name: &str, value: &RegValue) -> windows::core::Result<()> {
    let name = HSTRING::from(name);
    // SAFETY: 열린 키에 값을 쓴다. 데이터 버퍼는 호출 동안 유효하다.
    unsafe {
        match value {
            RegValue::Str(s) => {
                let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
                let bytes = std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2);
                RegSetValueExW(key, &name, None, REG_SZ, Some(bytes)).ok()
            }
            RegValue::Dword(v) => {
                RegSetValueExW(key, &name, None, REG_DWORD, Some(&v.to_le_bytes())).ok()
            }
        }
    }
}

// ── WebView2 Runtime ──────────────────────────────────────────────────

/// Runtime 이 없으면 설치한다. 설치하지 못했으면 사용자에게 알릴 문구를 돌려준다.
fn ensure_webview2(args: &Args) -> Option<String> {
    if noah_webview2::runtime_version().is_ok() {
        return None;
    }
    let declined = "Microsoft Edge WebView2 Runtime 이 없어 브라우저가 실행되지 않습니다. \
                    https://developer.microsoft.com/microsoft-edge/webview2/ 에서 설치해 주세요.";
    if !args.quiet
        && !ask(
            "Microsoft Edge WebView2 Runtime 이 설치되어 있지 않습니다 (브라우저 엔진).\n\n\
             Microsoft 에서 내려받아 함께 설치할까요?\n(인터넷 연결 필요, 설치에 1~2분 걸릴 수 있습니다)",
        )
    {
        return Some(declined.to_owned());
    }
    match install_webview2(args.quiet) {
        Ok(()) if noah_webview2::runtime_version().is_ok() => None,
        Ok(()) => Some(format!(
            "WebView2 Runtime 설치 프로그램은 끝났지만 Runtime 을 찾을 수 없습니다. {declined}"
        )),
        Err(e) => Some(format!(
            "WebView2 Runtime 을 설치하지 못했습니다 ({e}). {declined}"
        )),
    }
}

fn install_webview2(quiet: bool) -> Result<(), String> {
    let work = std::env::temp_dir().join(format!("noah-setup-{}", std::process::id()));
    std::fs::create_dir_all(&work).map_err(|e| format!("임시 폴더: {e}"))?;
    let result = download_and_run_bootstrapper(&work, quiet);
    let _ = std::fs::remove_dir_all(&work);
    result
}

fn download_and_run_bootstrapper(work: &Path, quiet: bool) -> Result<(), String> {
    let installer = work.join("MicrosoftEdgeWebview2Setup.exe");
    // SAFETY: 동기 다운로드. 문자열은 호출 동안 유효하다.
    unsafe {
        URLDownloadToFileW(
            None,
            &HSTRING::from(cli::WEBVIEW2_BOOTSTRAPPER_URL),
            &HSTRING::from(installer.as_os_str()),
            0,
            None,
        )
    }
    .map_err(|e| format!("내려받기 실패: {}", e.message()))?;
    // 내려받은 파일은 실행하기 전에 Authenticode 서명이 유효한지 확인한다.
    if !signature_is_valid(&installer) {
        return Err(
            "내려받은 설치 프로그램의 서명을 확인할 수 없어 실행하지 않았습니다".to_owned(),
        );
    }
    let mut command = Command::new(&installer);
    if quiet {
        command.args(["/silent", "/install"]);
    } else {
        command.arg("/install"); // Microsoft 의 진행 화면을 보여 준다.
    }
    let status = command
        .status()
        .map_err(|e| format!("설치 프로그램 실행 실패: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("설치 프로그램 종료 코드 {:?}", status.code()))
    }
}

/// 파일의 Authenticode 서명이 신뢰할 수 있는 인증서로 유효한가.
fn signature_is_valid(path: &Path) -> bool {
    let wide = HSTRING::from(path.as_os_str());
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide.as_ptr()),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: 위 구조체들은 두 호출 동안 유효하다. VERIFY 후 CLOSE 로 상태를 해제한다.
    unsafe {
        let status = WinVerifyTrust(
            HWND::default(),
            &mut action,
            (&mut data as *mut WINTRUST_DATA).cast::<c_void>(),
        );
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(
            HWND::default(),
            &mut action,
            (&mut data as *mut WINTRUST_DATA).cast::<c_void>(),
        );
        status == 0
    }
}

// ── 제거 ────────────────────────────────────────────────────────────────

fn uninstall(args: &Args) -> i32 {
    let me = match std::env::current_exe() {
        Ok(me) => me,
        Err(e) => {
            report(
                args,
                &format!("제거 프로그램 경로 확인 실패: {e}"),
                MB_ICONERROR,
            );
            return EXIT_FAILED;
        }
    };
    let dir = match &args.dir {
        Some(dir) => dir.clone(),
        // 설치 폴더의 uninstall.exe 로 실행됐으면 그 폴더, 아니면 기본 위치.
        None => match me.parent() {
            Some(parent) if parent.join(BROWSER_EXE).exists() => parent.to_path_buf(),
            _ => match install_dir(args) {
                Ok(dir) => dir,
                Err(message) => {
                    report(args, &message, MB_ICONERROR);
                    return EXIT_FAILED;
                }
            },
        },
    };

    if args.wait_pid.is_none() {
        if !args.quiet
            && !ask(&format!(
                "{PRODUCT} 를 제거할까요?\n\n설치 위치: {}\n\n방문한 사이트의 쿠키·캐시 같은 사용자 데이터는 \
                 지우지 않습니다 (%LOCALAPPDATA%\\NOAHSOFT\\Browser).",
                dir.display()
            ))
        {
            return EXIT_CANCELLED;
        }
        // 실행 중인 자기 자신은 지울 수 없으므로 임시 폴더의 사본으로 넘긴다.
        if cli::is_within(&me, &dir) {
            return match relaunch_from_temp(&me, &dir, args.quiet) {
                Ok(()) => EXIT_OK,
                Err(e) => {
                    report(
                        args,
                        &format!("제거를 시작하지 못했습니다: {e}"),
                        MB_ICONERROR,
                    );
                    EXIT_FAILED
                }
            };
        }
    } else if let Some(pid) = args.wait_pid {
        wait_for_exit(pid);
    }

    match remove_installation(&dir) {
        Ok(()) => {
            if !args.quiet {
                message_box(
                    &format!("{PRODUCT} 를 제거했습니다."),
                    MB_OK | MB_ICONINFORMATION,
                );
            }
            EXIT_OK
        }
        Err(message) => {
            report(
                args,
                &format!("제거하지 못했습니다.\n\n{message}"),
                MB_ICONERROR,
            );
            EXIT_FAILED
        }
    }
}

/// 임시 폴더로 옮긴 제거 프로그램 사본의 이름 접두어.
const TEMP_UNINSTALLER_PREFIX: &str = "noah-browser-uninstall-";

fn relaunch_from_temp(me: &Path, dir: &Path, quiet: bool) -> io::Result<()> {
    let copy = std::env::temp_dir().join(format!(
        "{TEMP_UNINSTALLER_PREFIX}{}.exe",
        std::process::id()
    ));
    std::fs::copy(me, &copy)?;
    let mut command = Command::new(&copy);
    command
        .arg("--uninstall")
        .arg("--dir")
        .arg(dir)
        .arg("--wait-pid")
        .arg(std::process::id().to_string());
    if quiet {
        command.arg("--quiet");
    }
    command.current_dir(std::env::temp_dir()).spawn()?;
    Ok(())
}

/// 이전 제거 때 임시 폴더에 남은 사본을 지운다. 실행 중인 자기 자신은 지워지지 않으므로 그대로 남는다
/// (자기 자신을 지울 수 없어 생기는 파일이라, 다음 설치/제거 때 정리한다).
fn remove_stale_temp_uninstallers() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(TEMP_UNINSTALLER_PREFIX) && name.ends_with(".exe") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn wait_for_exit(pid: u32) {
    // SAFETY: 동기화 권한으로만 연 프로세스 핸들을 기다린 뒤 닫는다. 이미 끝났으면 열기에 실패한다.
    unsafe {
        if let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            // 시간이 지나도 계속 진행한다. 파일이 아직 잠겨 있으면 지우기 단계에서 오류로 알린다.
            let _ = WaitForSingleObject(handle, 15_000);
            let _ = CloseHandle(handle);
        }
    }
}

/// 설치한 파일, 바로 가기, 제거 정보만 지운다. 폴더는 비어 있을 때만 지운다
/// (`--dir` 로 사용자가 고른 폴더의 다른 파일을 지우지 않기 위해).
fn remove_installation(dir: &Path) -> Result<(), String> {
    let exe = dir.join(BROWSER_EXE);
    if let Err(e) = remove_file_if_exists(&exe) {
        return Err(describe_write_error(&exe, &e));
    }
    if let Some(link) = start_menu_shortcut() {
        let _ = remove_file_if_exists(&link);
    }
    // SAFETY: HKCU 아래 이 제품의 제거 정보 키만 지운다.
    let status = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(cli::UNINSTALL_KEY)) };
    if status.is_err() && status.0 != 2 {
        // ERROR_FILE_NOT_FOUND(2) 는 이미 없는 것이므로 괜찮다.
        return Err(format!("제거 정보를 지우지 못했습니다 (오류 {})", status.0));
    }
    let uninstaller = dir.join(UNINSTALL_EXE);
    remove_file_if_exists(&uninstaller).map_err(|e| describe_write_error(&uninstaller, &e))?;
    let _ = std::fs::remove_dir(dir); // 비어 있지 않으면 남겨 둔다.
    Ok(())
}

fn remove_file_if_exists(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

// ── 공통 ────────────────────────────────────────────────────────────────

fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    // SAFETY: 성공 시 CoTaskMem 문자열을 반환하며, 복사 후 CoTaskMemFree 로 해제한다.
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0 as *const c_void));
        text.map(PathBuf::from).filter(|p| p.is_absolute())
    }
}

fn message_box(text: &str, style: MESSAGEBOX_STYLE) -> i32 {
    let title = format!("{PRODUCT} 설치");
    // SAFETY: 모달 메시지 상자. 문자열은 호출 동안 유효하다.
    unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(title), style).0 }
}

fn ask(text: &str) -> bool {
    message_box(text, MB_YESNO | MB_ICONQUESTION) == IDYES.0
}

/// `--quiet` 이 아니면 대화상자로 알린다 (조용한 모드의 결과는 종료 코드로만 전달).
fn report(args: &Args, text: &str, icon: MESSAGEBOX_STYLE) {
    if !args.quiet {
        message_box(text, MB_OK | icon);
    }
}
