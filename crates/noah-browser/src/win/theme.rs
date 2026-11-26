//! 창 테마: Windows 의 앱 모드(밝게/어둡게) 설정을 따라 제목 표시줄과 브라우저 UI 색을 맞춘다.
//!
//! - 제목 표시줄: DWM 의 `DWMWA_USE_IMMERSIVE_DARK_MODE` (Windows 10 2004 이상은 20, 1809~1909 는 19).
//! - 버튼, 주소창: 시스템 비주얼 스타일의 어두운 변형(`DarkMode_Explorer`, `DarkMode_CFD`)과
//!   `WM_CTLCOLOR*` 색.
//! - 탭 표시줄, 상태 표시줄: 어두운 비주얼 스타일이 없으므로 서브클래스에서 직접 그린다.
//! - 메인 창 배경(툴바 영역): `WM_ERASEBKGND` 에서 칠한다.
//!
//! 밝은 테마와 고대비 모드에서는 아무것도 직접 그리지 않고 시스템 기본 그리기를 쓴다.
//! 현재 색은 UI 스레드의 thread-local 에 두어, 앱 상태를 빌리지 않은 채(재진입 중에도) 그릴 수 있게 한다.

use std::cell::Cell;
use std::ffi::c_void;

use noah_webview2::ColorScheme;
use windows::core::{w, BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{COLORREF, ERROR_SUCCESS, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWINDOWATTRIBUTE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
    DrawTextW, EndPaint, FillRect, GetStockObject, RedrawWindow, SelectObject, SetBkColor,
    SetBkMode, SetDCBrushColor, SetTextColor, DC_BRUSH, DRAW_TEXT_FORMAT, DT_CENTER,
    DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HBRUSH, HDC, HGDIOBJ, PAINTSTRUCT,
    RDW_ALLCHILDREN, RDW_ERASE, RDW_FRAME, RDW_INVALIDATE, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::Controls::{
    SetWindowTheme, SB_GETPARTS, SB_GETRECT, SB_GETTEXTLENGTHW, SB_GETTEXTW, TCIF_TEXT, TCITEMW,
    TCM_GETCURSEL, TCM_GETITEMCOUNT, TCM_GETITEMRECT, TCM_GETITEMW,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, SendMessageW, SystemParametersInfoW, SPI_GETHIGHCONTRAST,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_ERASEBKGND,
    WM_GETFONT, WM_NCDESTROY, WM_PAINT, WM_SETTINGCHANGE, WM_SYSCOLORCHANGE, WM_THEMECHANGED,
};

use super::ui::{scale, Controls};

/// 사용자가 고른 테마. 설정 화면이 생기기 전까지는 환경 변수 `NOAH_THEME` 로만 바꾼다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preference {
    /// Windows 의 앱 모드 설정을 따른다 (기본값). 설정을 바꾸면 실행 중에도 바로 반영한다.
    System,
    Light,
    Dark,
}

impl Preference {
    pub fn from_env() -> Self {
        Self::parse(std::env::var("NOAH_THEME").ok().as_deref())
    }

    fn parse(value: Option<&str>) -> Self {
        match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("dark") => Self::Dark,
            Some("light") => Self::Light,
            _ => Self::System,
        }
    }

    /// 웹페이지에 알릴 `prefers-color-scheme`. 시스템을 따를 때는 WebView2 기본값(Auto)을 둔다.
    pub fn color_scheme(self) -> ColorScheme {
        match self {
            Self::System => ColorScheme::Auto,
            Self::Light => ColorScheme::Light,
            Self::Dark => ColorScheme::Dark,
        }
    }
}

/// 어두운 테마에서 직접 그리는 색.
#[derive(Debug, Clone, Copy)]
struct Palette {
    /// 탭 표시줄 배경 (선택되지 않은 탭).
    frame: COLORREF,
    /// 툴바, 선택된 탭, 상태 표시줄.
    surface: COLORREF,
    /// 주소창 입력 영역.
    input: COLORREF,
    text: COLORREF,
    /// 선택되지 않은 탭 제목.
    text_dim: COLORREF,
    /// 구분선.
    border: COLORREF,
}

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16)
}

const DARK: Palette = Palette {
    frame: rgb(0x20, 0x20, 0x20),
    surface: rgb(0x2c, 0x2c, 0x2c),
    input: rgb(0x1c, 0x1c, 0x1c),
    text: rgb(0xf3, 0xf3, 0xf3),
    text_dim: rgb(0xb0, 0xb0, 0xb0),
    border: rgb(0x45, 0x45, 0x45),
};

thread_local! {
    /// 직접 그릴 색. `None` 이면 시스템 기본 그리기 (밝은 테마, 고대비).
    static PALETTE: Cell<Option<Palette>> = const { Cell::new(None) };
}

fn palette() -> Option<Palette> {
    PALETTE.get()
}

/// 지금 어두운 테마를 써야 하는가. 고대비 모드에서는 항상 시스템 색을 쓴다.
pub fn resolve(preference: Preference) -> bool {
    if high_contrast() {
        return false;
    }
    match preference {
        Preference::System => system_uses_dark(),
        Preference::Light => false,
        Preference::Dark => true,
    }
}

/// `HKCU\...\Themes\Personalize\AppsUseLightTheme` 가 0 이면 앱 어두운 모드.
/// 값이 없으면(Windows 10 1809 이전 등) 밝은 모드로 본다.
fn system_uses_dark() -> bool {
    let mut value: u32 = 1;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: DWORD 크기의 출력 버퍼와 그 크기를 넘긴다.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut c_void),
            Some(&mut size),
        )
    };
    status == ERROR_SUCCESS && value == 0
}

fn high_contrast() -> bool {
    let mut hc = HIGHCONTRASTW {
        cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    // SAFETY: cbSize 를 채운 HIGHCONTRASTW 를 넘긴다.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cbSize,
            Some(&mut hc as *mut HIGHCONTRASTW as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok();
    ok && hc.dwFlags.0 & HCF_HIGHCONTRASTON.0 != 0
}

const SUBCLASS_ID: usize = 1;

/// 탭 표시줄과 상태 표시줄을 서브클래스한다. 컨트롤 생성 직후 한 번 호출한다.
/// 밝은 테마에서는 서브클래스가 모든 메시지를 그대로 넘긴다.
pub fn install(controls: &Controls) {
    // SAFETY: 이 스레드가 만든 유효한 자식 컨트롤. 서브클래스는 WM_NCDESTROY 에서 해제한다.
    unsafe {
        if !SetWindowSubclass(controls.tab_strip, Some(tab_strip_proc), SUBCLASS_ID, 0).as_bool() {
            tracing::warn!("탭 표시줄 서브클래스 실패: 어두운 테마에서도 기본 색으로 그려집니다");
        }
        if !SetWindowSubclass(controls.status, Some(status_bar_proc), SUBCLASS_ID, 0).as_bool() {
            tracing::warn!("상태 표시줄 서브클래스 실패: 어두운 테마에서도 기본 색으로 그려집니다");
        }
    }
}

/// 테마를 적용하고 창 전체를 다시 그린다.
pub fn apply(main: HWND, controls: &Controls, dark: bool) {
    PALETTE.set(dark.then_some(DARK));
    set_title_bar(main, dark);
    let (button_theme, edit_theme) = if dark {
        (w!("DarkMode_Explorer"), w!("DarkMode_CFD"))
    } else {
        // 둘 다 null 이면 앞서 지정한 비주얼 스타일 연결을 없애고 기본으로 돌아간다.
        (PCWSTR::null(), PCWSTR::null())
    };
    // SAFETY: 유효한 창/컨트롤 핸들. 문자열은 정적이다.
    unsafe {
        for hwnd in controls.buttons() {
            let _ = SetWindowTheme(hwnd, button_theme, PCWSTR::null());
        }
        let _ = SetWindowTheme(controls.address, edit_theme, PCWSTR::null());
        let _ = RedrawWindow(
            Some(main),
            None,
            None,
            RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_ALLCHILDREN,
        );
    }
}

fn set_title_bar(hwnd: HWND, dark: bool) {
    let value = BOOL::from(dark);
    let data = &value as *const BOOL as *const c_void;
    let size = std::mem::size_of::<BOOL>() as u32;
    // SAFETY: BOOL 하나를 가리키는 포인터와 그 크기. 지원하지 않는 OS 에서는 오류만 반환한다.
    unsafe {
        if DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, data, size).is_err() {
            // Windows 10 1809~1909 는 문서화되기 전 번호(19)를 쓴다.
            let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(19), data, size);
        }
    }
}

/// 테마 설정 변경 알림인가 (앱 모드 전환, 고대비 전환, 비주얼 스타일 변경).
pub fn is_change_notification(msg: u32, lparam: LPARAM) -> bool {
    match msg {
        WM_THEMECHANGED | WM_SYSCOLORCHANGE => true,
        WM_SETTINGCHANGE if lparam.0 != 0 => {
            // SAFETY: WM_SETTINGCHANGE 의 lParam 은 null 이 아니면 설정 이름 문자열이다.
            let name = unsafe { PCWSTR(lparam.0 as *const u16).to_string() };
            name.is_ok_and(|n| n == "ImmersiveColorSet")
        }
        _ => false,
    }
}

/// 메인 창 메시지 중 테마가 처리하는 것 (배경 지우기, 자식 컨트롤 색).
/// 앱 상태를 빌리지 않으므로 재진입 중에도 호출할 수 있다.
pub fn handle_main_message(hwnd: HWND, msg: u32, wparam: WPARAM) -> Option<LRESULT> {
    let p = palette()?;
    let hdc = HDC(wparam.0 as *mut c_void);
    match msg {
        WM_ERASEBKGND => {
            let mut rc = RECT::default();
            // SAFETY: 유효한 창 핸들과 이 메시지가 넘긴 DC.
            unsafe {
                let _ = GetClientRect(hwnd, &mut rc);
            }
            fill(hdc, &rc, p.surface);
            Some(LRESULT(1))
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORBTN => {
            let background = if msg == WM_CTLCOLOREDIT {
                p.input
            } else {
                p.surface
            };
            // SAFETY: 메시지가 넘긴 컨트롤 DC 에 색을 지정한다. DC 브러시는 재고 객체라 해제하지 않는다.
            unsafe {
                SetTextColor(hdc, p.text);
                SetBkColor(hdc, background);
                SetDCBrushColor(hdc, background);
                Some(LRESULT(GetStockObject(DC_BRUSH).0 as isize))
            }
        }
        _ => None,
    }
}

// ── 직접 그리기 ─────────────────────────────────────────────────────────

unsafe extern "system" fn tab_strip_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    subclass_proc(
        hwnd,
        msg,
        wparam,
        lparam,
        Some(tab_strip_proc),
        draw_tab_strip,
    )
}

unsafe extern "system" fn status_bar_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    subclass_proc(
        hwnd,
        msg,
        wparam,
        lparam,
        Some(status_bar_proc),
        draw_status_bar,
    )
}

type SubclassFn = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM, usize, usize) -> LRESULT;

fn subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    this: Option<SubclassFn>,
    draw: fn(HWND, HDC, RECT, &Palette),
) -> LRESULT {
    if msg == WM_NCDESTROY {
        // SAFETY: install() 에서 같은 프로시저와 ID 로 등록한 서브클래스.
        unsafe {
            let _ = RemoveWindowSubclass(hwnd, this, SUBCLASS_ID);
        }
    } else if let Some(p) = palette() {
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                paint_buffered(hwnd, |dc, rc| draw(hwnd, dc, rc, &p));
                return LRESULT(0);
            }
            _ => {}
        }
    }
    // SAFETY: 서브클래스 프로시저 안에서 다음 프로시저로 넘긴다.
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

/// BeginPaint/EndPaint 사이에 메모리 DC 에 그린 뒤 한 번에 옮긴다 (깜박임 방지).
fn paint_buffered(hwnd: HWND, draw: impl FnOnce(HDC, RECT)) {
    // SAFETY: WM_PAINT 처리 중 유효한 창 핸들. 만든 GDI 객체는 모두 이 함수 안에서 원래대로 돌리고 해제한다.
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc.is_invalid() {
            return;
        }
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let (width, height) = (rc.right - rc.left, rc.bottom - rc.top);
        if width > 0 && height > 0 {
            let mem = CreateCompatibleDC(Some(hdc));
            let bitmap = CreateCompatibleBitmap(hdc, width, height);
            if !mem.is_invalid() && !bitmap.is_invalid() {
                let old_bitmap = SelectObject(mem, bitmap.into());
                let font = SendMessageW(hwnd, WM_GETFONT, None, None);
                let old_font =
                    (font.0 != 0).then(|| SelectObject(mem, HGDIOBJ(font.0 as *mut c_void)));
                SetBkMode(mem, TRANSPARENT);
                draw(mem, rc);
                let _ = BitBlt(hdc, 0, 0, width, height, Some(mem), 0, 0, SRCCOPY);
                if let Some(old) = old_font {
                    SelectObject(mem, old);
                }
                SelectObject(mem, old_bitmap);
            }
            if !bitmap.is_invalid() {
                let _ = DeleteObject(bitmap.into());
            }
            if !mem.is_invalid() {
                let _ = DeleteDC(mem);
            }
        }
        let _ = EndPaint(hwnd, &ps);
    }
}

fn fill(dc: HDC, rect: &RECT, color: COLORREF) {
    // SAFETY: 유효한 DC. DC 브러시는 재고 객체라 해제하지 않는다.
    unsafe {
        SetDCBrushColor(dc, color);
        FillRect(dc, rect, HBRUSH(GetStockObject(DC_BRUSH).0));
    }
}

fn draw_text(dc: HDC, text: &mut [u16], rect: &RECT, color: COLORREF, format: DRAW_TEXT_FORMAT) {
    let mut rect = *rect;
    // SAFETY: 유효한 DC 와 텍스트 버퍼 (DT_MODIFYSTRING 을 쓰지 않으므로 버퍼는 바뀌지 않는다).
    unsafe {
        SetTextColor(dc, color);
        DrawTextW(dc, text, &mut rect, format);
    }
}

fn dpi_of(hwnd: HWND) -> u32 {
    // SAFETY: 유효한 창 핸들.
    match unsafe { GetDpiForWindow(hwnd) } {
        0 => 96,
        dpi => dpi,
    }
}

/// 크롬 계열 모양: 선택된 탭은 툴바와 같은 색으로 이어지고, 나머지는 어두운 바탕에 구분선만 둔다.
fn draw_tab_strip(hwnd: HWND, dc: HDC, client: RECT, p: &Palette) {
    fill(dc, &client, p.frame);
    let pad = scale(8, dpi_of(hwnd));
    // SAFETY: 이 창(탭 컨트롤)에 보내는 조회 메시지. 구조체와 버퍼는 호출 동안 유효하다.
    unsafe {
        let count =
            usize::try_from(SendMessageW(hwnd, TCM_GETITEMCOUNT, None, None).0).unwrap_or(0);
        let selected = SendMessageW(hwnd, TCM_GETCURSEL, None, None).0;
        let mut items_bottom = client.top;
        for index in 0..count {
            let mut r = RECT::default();
            let ok = SendMessageW(
                hwnd,
                TCM_GETITEMRECT,
                Some(WPARAM(index)),
                Some(LPARAM(&mut r as *mut RECT as isize)),
            )
            .0 != 0;
            if !ok {
                continue;
            }
            items_bottom = items_bottom.max(r.bottom);
            let is_selected = isize::try_from(index).is_ok_and(|i| i == selected);
            if is_selected {
                let tab = RECT {
                    bottom: client.bottom,
                    ..r
                };
                fill(dc, &tab, p.surface);
            } else {
                let inset = (r.bottom - r.top) / 4;
                let separator = RECT {
                    left: r.right - 1,
                    top: r.top + inset,
                    right: r.right,
                    bottom: r.bottom - inset,
                };
                fill(dc, &separator, p.border);
            }

            let mut buf = [0u16; 128];
            let mut item = TCITEMW {
                mask: TCIF_TEXT,
                pszText: PWSTR(buf.as_mut_ptr()),
                cchTextMax: buf.len() as i32,
                ..Default::default()
            };
            let got = SendMessageW(
                hwnd,
                TCM_GETITEMW,
                Some(WPARAM(index)),
                Some(LPARAM(&mut item as *mut TCITEMW as isize)),
            )
            .0 != 0;
            if got && !item.pszText.is_null() {
                let mut text = item.pszText.as_wide().to_vec();
                let text_rect = RECT {
                    left: r.left + pad,
                    right: r.right - pad,
                    ..r
                };
                // '&' 는 tab_label() 이 '&&' 로 바꿔 두었으므로 DT_NOPREFIX 없이 그린다 (기본 그리기와 같게).
                draw_text(
                    dc,
                    &mut text,
                    &text_rect,
                    if is_selected { p.text } else { p.text_dim },
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_END_ELLIPSIS,
                );
            }
        }
        if items_bottom > client.top && items_bottom < client.bottom {
            let band = RECT {
                top: items_bottom,
                ..client
            };
            fill(dc, &band, p.surface);
        }
    }
}

fn draw_status_bar(hwnd: HWND, dc: HDC, client: RECT, p: &Palette) {
    fill(dc, &client, p.surface);
    let top_line = RECT {
        bottom: client.top + 1,
        ..client
    };
    fill(dc, &top_line, p.border);
    let pad = scale(6, dpi_of(hwnd));
    // SAFETY: 이 창(상태 표시줄)에 보내는 조회 메시지. 배열과 버퍼는 호출 동안 유효하다.
    unsafe {
        let mut edges = [0i32; 8];
        let parts = SendMessageW(
            hwnd,
            SB_GETPARTS,
            Some(WPARAM(edges.len())),
            Some(LPARAM(edges.as_mut_ptr() as isize)),
        )
        .0;
        let parts = usize::try_from(parts).unwrap_or(0).min(edges.len());
        for index in 0..parts {
            let mut r = RECT::default();
            let ok = SendMessageW(
                hwnd,
                SB_GETRECT,
                Some(WPARAM(index)),
                Some(LPARAM(&mut r as *mut RECT as isize)),
            )
            .0 != 0;
            if !ok {
                continue;
            }
            if index > 0 {
                let separator = RECT {
                    left: r.left,
                    right: r.left + 1,
                    top: r.top + pad / 2,
                    bottom: r.bottom - pad / 2,
                };
                fill(dc, &separator, p.border);
            }
            let len = (SendMessageW(hwnd, SB_GETTEXTLENGTHW, Some(WPARAM(index)), None).0 & 0xFFFF)
                as usize;
            if len == 0 {
                continue;
            }
            let mut buf = vec![0u16; len + 1];
            SendMessageW(
                hwnd,
                SB_GETTEXTW,
                Some(WPARAM(index)),
                Some(LPARAM(buf.as_mut_ptr() as isize)),
            );
            let text_rect = RECT {
                left: r.left + pad,
                right: r.right - pad,
                ..r
            };
            draw_text(
                dc,
                &mut buf[..len],
                &text_rect,
                p.text,
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preference_from_env_value() {
        assert_eq!(Preference::parse(None), Preference::System);
        assert_eq!(Preference::parse(Some("")), Preference::System);
        assert_eq!(Preference::parse(Some("system")), Preference::System);
        assert_eq!(Preference::parse(Some(" Dark ")), Preference::Dark);
        assert_eq!(Preference::parse(Some("LIGHT")), Preference::Light);
        assert_eq!(Preference::parse(Some("blue")), Preference::System);
    }

    #[test]
    fn rgb_is_colorref_order() {
        assert_eq!(rgb(0x12, 0x34, 0x56).0, 0x0056_3412);
    }
}
