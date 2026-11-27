//! Win32 네이티브 컨트롤 (탭 표시줄, 툴바 버튼, 주소창, 상태 표시줄).
//!
//! UI 를 HTML/WebView 로 그리지 않으므로 페이지용 WebView2 외에 UI 전용 WebView2 인스턴스가 없다.

use noah_core::TabState;
use windows::core::{w, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, DeleteObject, GetDC, GetTextFaceW, ReleaseDC, SelectObject, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, FF_DONTCARE, FW_NORMAL, HFONT, HGDIOBJ,
    OUT_DEFAULT_PRECIS,
};
use windows::Win32::UI::Controls::{
    EM_SETCUEBANNER, SBARS_SIZEGRIP, SB_SETPARTS, SB_SETTEXTW, STATUSCLASSNAMEW, TCIF_TEXT,
    TCITEMW, TCM_DELETEALLITEMS, TCM_GETCURSEL, TCM_INSERTITEMW, TCM_SETCURSEL, TCM_SETITEMSIZE,
    TCM_SETITEMW, TCS_FIXEDWIDTH, TCS_FOCUSNEVER, WC_TABCONTROLW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, GetClientRect, GetWindowRect, MoveWindow, SendMessageW, SetWindowTextW,
    BS_PUSHBUTTON, ES_AUTOHSCROLL, HMENU, WINDOW_EX_STYLE, WINDOW_STYLE, WM_SETFONT, WM_SIZE,
    WS_CHILD, WS_CLIPSIBLINGS, WS_EX_CLIENTEDGE, WS_TABSTOP, WS_VISIBLE,
};

use noah_webview2::Bounds;

pub const ID_BACK: u16 = 101;
pub const ID_FORWARD: u16 = 102;
pub const ID_RELOAD: u16 = 103;
pub const ID_ADDRESS: u16 = 104;
pub const ID_NEW_TAB: u16 = 105;
pub const ID_CLOSE_TAB: u16 = 106;
pub const ID_TAB_STRIP: u16 = 107;
pub const ID_STATUS: u16 = 108;

// 96 DPI 기준 크기
const TAB_STRIP_H: i32 = 30;
const TAB_W: i32 = 200;
const TOOLBAR_H: i32 = 36;
const BUTTON_W: i32 = 34;
const BUTTON_H: i32 = 28;
const ADDRESS_H: i32 = 26;
const PAD: i32 = 4;
const MEMORY_PART_W: i32 = 620;

/// 탭 제목 최대 표시 글자 수.
const TAB_LABEL_CHARS: usize = 28;

pub fn scale(value: i32, dpi: u32) -> i32 {
    // MulDiv 와 같은 반올림
    ((i64::from(value) * i64::from(dpi) + 48) / 96) as i32
}

/// 아이콘 글리프. Segoe MDL2 Assets 가 없는 시스템에서는 텍스트로 대체한다.
#[derive(Clone, Copy)]
pub struct Glyphs {
    pub back: &'static str,
    pub forward: &'static str,
    pub reload: &'static str,
    pub stop: &'static str,
    pub new_tab: &'static str,
    pub close_tab: &'static str,
}

const ICON_GLYPHS: Glyphs = Glyphs {
    back: "\u{E72B}",
    forward: "\u{E72A}",
    reload: "\u{E72C}",
    stop: "\u{E711}",
    new_tab: "\u{E710}",
    close_tab: "\u{E8BB}",
};

const TEXT_GLYPHS: Glyphs = Glyphs {
    back: "<",
    forward: ">",
    reload: "R",
    stop: "X",
    new_tab: "+",
    close_tab: "x",
};

const ICON_FONT: &str = "Segoe MDL2 Assets";
const UI_FONT: &str = "Segoe UI";

/// GDI 폰트. drop 시 `DeleteObject` 로 해제한다.
pub struct Fonts {
    pub ui: HFONT,
    pub icon: HFONT,
    pub glyphs: Glyphs,
}

impl Fonts {
    pub fn new(dpi: u32) -> Self {
        let ui = create_font(UI_FONT, 9, dpi);
        let icon = create_font(ICON_FONT, 10, dpi);
        let glyphs = if font_face_matches(icon, ICON_FONT) {
            ICON_GLYPHS
        } else {
            TEXT_GLYPHS
        };
        Self { ui, icon, glyphs }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        // SAFETY: 이 구조체가 만든 폰트이며, 컨트롤에서 더 이상 쓰지 않는 시점(교체 후/종료 시)에 해제된다.
        unsafe {
            if !self.ui.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.ui.0));
            }
            if !self.icon.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.icon.0));
            }
        }
    }
}

fn create_font(face: &str, point: i32, dpi: u32) -> HFONT {
    let height = -((i64::from(point) * i64::from(dpi) + 36) / 72) as i32;
    // SAFETY: 표준 GDI 폰트 생성. 실패 시 무효 핸들을 반환하며 컨트롤은 시스템 폰트를 쓴다.
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            FF_DONTCARE.0 as u32,
            &HSTRING::from(face),
        )
    }
}

/// 요청한 글꼴이 실제로 선택되는지 확인한다 (없으면 GDI 가 다른 글꼴로 대체한다).
fn font_face_matches(font: HFONT, face: &str) -> bool {
    if font.is_invalid() {
        return false;
    }
    // SAFETY: 화면 DC 를 얻어 폰트를 잠시 선택한 뒤 원래 객체로 되돌리고 DC 를 반환한다.
    unsafe {
        let dc = GetDC(None);
        if dc.is_invalid() {
            return false;
        }
        let old = SelectObject(dc, HGDIOBJ(font.0));
        let mut buf = [0u16; 64];
        let len = GetTextFaceW(dc, Some(&mut buf));
        SelectObject(dc, old);
        ReleaseDC(None, dc);
        let len = usize::try_from(len).unwrap_or(0).min(buf.len());
        let actual = String::from_utf16_lossy(&buf[..len]);
        actual.trim_end_matches('\0').eq_ignore_ascii_case(face)
    }
}

/// 메인 창의 자식 컨트롤 핸들. 창이 파괴되면 자식도 함께 파괴되므로 별도 해제는 없다.
pub struct Controls {
    pub tab_strip: HWND,
    pub back: HWND,
    pub forward: HWND,
    pub reload: HWND,
    pub address: HWND,
    pub new_tab: HWND,
    pub close_tab: HWND,
    pub status: HWND,
}

fn create_child(
    parent: HWND,
    instance: HINSTANCE,
    class: PCWSTR,
    text: &str,
    style: WINDOW_STYLE,
    ex_style: WINDOW_EX_STYLE,
    id: u16,
) -> Result<HWND> {
    // SAFETY: parent 는 유효한 창이며, HMENU 자리에 자식 컨트롤 ID 를 넘기는 것은 Win32 규약이다.
    unsafe {
        CreateWindowExW(
            ex_style,
            class,
            &HSTRING::from(text),
            WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | style,
            0,
            0,
            0,
            0,
            Some(parent),
            Some(HMENU(usize::from(id) as *mut _)),
            Some(instance),
            None,
        )
    }
}

impl Controls {
    pub fn create(parent: HWND, instance: HINSTANCE, glyphs: &Glyphs) -> Result<Self> {
        let button = |text: &str, id: u16| {
            create_child(
                parent,
                instance,
                w!("BUTTON"),
                text,
                WINDOW_STYLE(BS_PUSHBUTTON as u32) | WS_TABSTOP,
                WINDOW_EX_STYLE(0),
                id,
            )
        };
        let tab_strip = create_child(
            parent,
            instance,
            WC_TABCONTROLW,
            "",
            WINDOW_STYLE(TCS_FOCUSNEVER | TCS_FIXEDWIDTH),
            WINDOW_EX_STYLE(0),
            ID_TAB_STRIP,
        )?;
        let back = button(glyphs.back, ID_BACK)?;
        let forward = button(glyphs.forward, ID_FORWARD)?;
        let reload = button(glyphs.reload, ID_RELOAD)?;
        let address = create_child(
            parent,
            instance,
            w!("EDIT"),
            "",
            WINDOW_STYLE(ES_AUTOHSCROLL as u32) | WS_TABSTOP,
            WS_EX_CLIENTEDGE,
            ID_ADDRESS,
        )?;
        let new_tab = button(glyphs.new_tab, ID_NEW_TAB)?;
        let close_tab = button(glyphs.close_tab, ID_CLOSE_TAB)?;
        let status = create_child(
            parent,
            instance,
            STATUSCLASSNAMEW,
            "",
            WINDOW_STYLE(SBARS_SIZEGRIP),
            WINDOW_EX_STYLE(0),
            ID_STATUS,
        )?;

        let cue = HSTRING::from("검색어 또는 주소 입력");
        // SAFETY: EM_SETCUEBANNER 는 호출 동안 유효한 문자열 포인터를 받는다 (컨트롤이 복사).
        unsafe {
            SendMessageW(
                address,
                EM_SETCUEBANNER,
                Some(WPARAM(1)),
                Some(LPARAM(cue.as_ptr() as isize)),
            );
        }
        Ok(Self {
            tab_strip,
            back,
            forward,
            reload,
            address,
            new_tab,
            close_tab,
            status,
        })
    }

    pub fn apply_fonts(&self, fonts: &Fonts) {
        let set = |hwnd: HWND, font: HFONT| {
            // SAFETY: WM_SETFONT 는 폰트 핸들을 빌려 쓴다. 폰트는 Fonts 가 컨트롤보다 오래 유지한다.
            unsafe {
                SendMessageW(
                    hwnd,
                    WM_SETFONT,
                    Some(WPARAM(font.0 as usize)),
                    Some(LPARAM(1)),
                );
            }
        };
        for hwnd in [self.tab_strip, self.address, self.status] {
            set(hwnd, fonts.ui);
        }
        for hwnd in self.buttons() {
            set(hwnd, fonts.icon);
        }
    }

    /// 툴바 버튼 (아이콘 글리프 버튼).
    pub fn buttons(&self) -> [HWND; 5] {
        [
            self.back,
            self.forward,
            self.reload,
            self.new_tab,
            self.close_tab,
        ]
    }

    /// 컨트롤을 배치하고 WebView 가 들어갈 영역을 돌려준다.
    pub fn layout(&self, parent: HWND, dpi: u32) -> Bounds {
        let s = |v| scale(v, dpi);
        let mut client = RECT::default();
        // SAFETY: 유효한 창 핸들에 대한 조회/배치 호출.
        unsafe {
            let _ = GetClientRect(parent, &mut client);
            let width = client.right - client.left;
            let height = client.bottom - client.top;

            // 상태 표시줄은 WM_SIZE 를 받으면 스스로 크기를 맞춘다.
            SendMessageW(self.status, WM_SIZE, None, None);
            let mut status_rect = RECT::default();
            let _ = GetWindowRect(self.status, &mut status_rect);
            let status_h = status_rect.bottom - status_rect.top;
            let parts: [i32; 2] = [(width - s(MEMORY_PART_W)).max(width / 3), -1];
            SendMessageW(
                self.status,
                SB_SETPARTS,
                Some(WPARAM(parts.len())),
                Some(LPARAM(parts.as_ptr() as isize)),
            );

            let tab_h = s(TAB_STRIP_H);
            let _ = MoveWindow(self.tab_strip, 0, 0, width, tab_h, true);
            let item_size = make_lparam(s(TAB_W), tab_h - s(PAD));
            SendMessageW(self.tab_strip, TCM_SETITEMSIZE, None, Some(item_size));

            let top = tab_h;
            let toolbar_h = s(TOOLBAR_H);
            let (bw, bh, pad) = (s(BUTTON_W), s(BUTTON_H), s(PAD));
            let by = top + (toolbar_h - bh) / 2;
            let mut x = pad;
            for hwnd in [self.back, self.forward, self.reload] {
                let _ = MoveWindow(hwnd, x, by, bw, bh, true);
                x += bw + pad;
            }
            let right_buttons_w = 2 * (bw + pad);
            let address_w = (width - x - right_buttons_w - pad).max(s(80));
            let ah = s(ADDRESS_H);
            let _ = MoveWindow(
                self.address,
                x,
                top + (toolbar_h - ah) / 2,
                address_w,
                ah,
                true,
            );
            x += address_w + pad;
            for hwnd in [self.new_tab, self.close_tab] {
                let _ = MoveWindow(hwnd, x, by, bw, bh, true);
                x += bw + pad;
            }

            let content_top = top + toolbar_h;
            let content_bottom = (height - status_h).max(content_top);
            Bounds {
                left: 0,
                top: content_top,
                right: width.max(0),
                bottom: content_bottom,
            }
        }
    }

    pub fn set_status(&self, part: usize, text: &str) {
        let text = HSTRING::from(text);
        // SAFETY: SB_SETTEXTW 는 호출 동안 유효한 문자열을 복사한다.
        unsafe {
            SendMessageW(
                self.status,
                SB_SETTEXTW,
                Some(WPARAM(part)),
                Some(LPARAM(text.as_ptr() as isize)),
            );
        }
    }

    pub fn tab_strip_clear(&self) {
        // SAFETY: 단순 컨트롤 메시지.
        unsafe {
            SendMessageW(self.tab_strip, TCM_DELETEALLITEMS, None, None);
        }
    }

    pub fn tab_strip_insert(&self, index: usize, label: &str) {
        self.tab_strip_item(TCM_INSERTITEMW, index, label);
    }

    pub fn tab_strip_set(&self, index: usize, label: &str) {
        self.tab_strip_item(TCM_SETITEMW, index, label);
    }

    fn tab_strip_item(&self, message: u32, index: usize, label: &str) {
        let mut text: Vec<u16> = label.encode_utf16().chain(std::iter::once(0)).collect();
        let item = TCITEMW {
            mask: TCIF_TEXT,
            pszText: windows::core::PWSTR(text.as_mut_ptr()),
            ..Default::default()
        };
        // SAFETY: item 과 text 버퍼는 SendMessage 가 반환할 때까지 유효하다 (컨트롤이 복사).
        unsafe {
            SendMessageW(
                self.tab_strip,
                message,
                Some(WPARAM(index)),
                Some(LPARAM(&item as *const TCITEMW as isize)),
            );
        }
    }

    pub fn tab_strip_select(&self, index: Option<usize>) {
        // usize::MAX(-1) = 선택 없음
        let value = index.unwrap_or(usize::MAX);
        // SAFETY: 단순 컨트롤 메시지.
        unsafe {
            SendMessageW(self.tab_strip, TCM_SETCURSEL, Some(WPARAM(value)), None);
        }
    }

    pub fn tab_strip_selected(&self) -> Option<usize> {
        // SAFETY: 단순 컨트롤 메시지.
        let r = unsafe { SendMessageW(self.tab_strip, TCM_GETCURSEL, None, None) };
        usize::try_from(r.0).ok()
    }
}

pub fn set_text(hwnd: HWND, text: &str) {
    // SAFETY: 유효한 창 핸들, 호출 동안 유효한 문자열.
    unsafe {
        let _ = SetWindowTextW(hwnd, &HSTRING::from(text));
    }
}

pub fn get_text(hwnd: HWND) -> String {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowTextLengthW, GetWindowTextW};
    // SAFETY: 길이를 먼저 구해 충분한 버퍼를 넘긴다.
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        let Ok(len) = usize::try_from(len) else {
            return String::new();
        };
        if len == 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len + 1];
        let copied = GetWindowTextW(hwnd, &mut buf);
        let copied = usize::try_from(copied).unwrap_or(0).min(len);
        String::from_utf16_lossy(&buf[..copied])
    }
}

fn make_lparam(lo: i32, hi: i32) -> LPARAM {
    LPARAM(((lo as u16 as u32) | ((hi as u16 as u32) << 16)) as isize)
}

/// 탭 표시줄 라벨 (길면 말줄임).
pub fn tab_label(title: &str, media_playing: bool, state: TabState) -> String {
    let mut label = String::new();
    // 절전/언로드된 탭 표시 (기본 UI 폰트에 있는 글리프만 사용).
    match state {
        TabState::Suspended => label.push_str("‖ "),
        TabState::Unloaded => label.push_str("○ "),
        _ => {}
    }
    if media_playing {
        label.push_str("♪ ");
    }
    let mut chars = title.chars();
    label.extend(chars.by_ref().take(TAB_LABEL_CHARS));
    if chars.next().is_some() {
        label.push('…');
    }
    // '&' 는 탭 컨트롤에서 니모닉 접두어로 해석되므로 이스케이프한다.
    label.replace('&', "&&")
}
