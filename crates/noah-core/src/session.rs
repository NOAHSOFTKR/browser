//! 세션 복구: 종료할 때 열려 있던 탭(URL, 제목, 활성 탭)을 저장하고 다음 실행 때 되살린다.
//!
//! 파일 형식 (UTF-8 텍스트, 줄 단위, `→` 는 탭 문자):
//!
//! ```text
//! NOAHSOFT Browser session 1
//! active 1
//! https://example.com/→Example Domain
//! https://www.rust-lang.org/→Rust Programming Language
//! ```
//!
//! - 첫 줄은 형식 머리글과 버전. 모르는 버전이면 복원하지 않는다.
//! - `active <번호>` 는 0부터 센 활성 탭 위치, `active -` 는 저장된 탭 중 활성 탭이 없음(빈 탭이었음).
//! - 탭 줄은 `URL<TAB>제목`. URL 은 내비게이션 규칙([`address::is_allowed_navigation`])을 통과한
//!   http(s) 주소만 쓰고 읽는다. 빈 탭(`about:blank`)은 저장하지 않는다.
//! - 파일은 사용자 데이터 폴더에 있지만 손으로 고칠 수도 있으므로, 읽을 때 형식이 틀린 줄은 건너뛰고
//!   제목의 제어 문자는 공백으로 바꾸며 탭 수와 길이를 제한한다.
//!
//! 저장 범위는 언로드 후 복원과 같다 (URL 과 제목만. [`crate::Tab`] 참고).

use std::path::Path;

use crate::address;

const HEADER: &str = "NOAHSOFT Browser session 1";
/// 복원할 최대 탭 수 (손상되었거나 비정상적으로 큰 파일 대비).
pub const MAX_TABS: usize = 500;
/// 저장/복원할 URL 최대 길이 (바이트).
const MAX_URL_LEN: usize = 8 * 1024;
/// 저장/복원할 제목 최대 길이 (문자).
const MAX_TITLE_CHARS: usize = 300;

/// 저장된 탭 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTab {
    pub url: String,
    pub title: String,
}

/// 마지막 세션.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Session {
    pub tabs: Vec<SessionTab>,
    /// `tabs` 안의 활성 탭 위치. 활성 탭이 저장되지 않았으면(빈 탭) `None`.
    pub active: Option<usize>,
}

impl Session {
    /// 열린 탭 목록(순서대로 `(URL, 제목)`)과 활성 탭 위치로 세션을 만든다.
    /// 저장할 가치가 없는 탭(빈 탭, 허용되지 않는 주소)은 빼고, 활성 위치를 그에 맞게 옮긴다.
    pub fn capture<'a>(
        tabs: impl IntoIterator<Item = (&'a str, &'a str)>,
        active_index: Option<usize>,
    ) -> Self {
        let mut session = Session::default();
        for (index, (url, title)) in tabs.into_iter().enumerate() {
            if session.tabs.len() >= MAX_TABS {
                break;
            }
            let Some(tab) = SessionTab::new(url, title) else {
                continue;
            };
            if Some(index) == active_index {
                session.active = Some(session.tabs.len());
            }
            session.tabs.push(tab);
        }
        session
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    /// 파일 내용으로 만든다.
    pub fn to_text(&self) -> String {
        let mut text = String::with_capacity(64 + self.tabs.len() * 96);
        text.push_str(HEADER);
        text.push('\n');
        match self.active {
            Some(index) => text.push_str(&format!("active {index}\n")),
            None => text.push_str("active -\n"),
        }
        for tab in &self.tabs {
            text.push_str(&tab.url);
            text.push('\t');
            text.push_str(&tab.title);
            text.push('\n');
        }
        text
    }

    /// 파일 내용을 읽는다. 머리글이 다르면 `None` (다른 형식이거나 손상됨).
    pub fn parse(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        if lines.next()?.trim_start_matches('\u{feff}').trim_end() != HEADER {
            return None;
        }
        let mut session = Session::default();
        let mut active_line = None;
        for line in lines {
            if let Some(value) = line.strip_prefix("active ") {
                active_line = value.trim().parse::<usize>().ok();
                continue;
            }
            if session.tabs.len() >= MAX_TABS {
                break;
            }
            let (url, title) = line.split_once('\t').unwrap_or((line, ""));
            if let Some(tab) = SessionTab::new(url.trim(), title) {
                session.tabs.push(tab);
            }
        }
        // 건너뛴 줄이 있을 수 있으므로 범위를 벗어난 활성 위치는 버린다.
        session.active = active_line.filter(|&i| i < session.tabs.len());
        Some(session)
    }

    /// 파일에서 읽는다. 파일이 없으면 `Ok(None)`.
    pub fn load(path: &Path) -> std::io::Result<Option<Self>> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(Self::parse(&text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// 파일에 쓴다. 임시 파일에 다 쓴 뒤 이름을 바꿔, 쓰는 도중에 꺼져도 이전 내용이 남게 한다.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let temp = path.with_extension("txt.tmp");
        std::fs::write(&temp, self.to_text())?;
        std::fs::rename(&temp, path)
    }
}

impl SessionTab {
    /// 저장/복원할 수 있는 탭이면 정리된 값을 돌려준다.
    fn new(url: &str, title: &str) -> Option<Self> {
        let url = url.trim();
        if url.is_empty()
            || url.len() > MAX_URL_LEN
            || url.eq_ignore_ascii_case("about:blank")
            || url.chars().any(char::is_control)
            || !address::is_allowed_navigation(url)
        {
            return None;
        }
        let title: String = title
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(MAX_TITLE_CHARS)
            .collect();
        Some(Self {
            url: url.to_owned(),
            title: title.trim().to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(url: &str, title: &str) -> SessionTab {
        SessionTab {
            url: url.into(),
            title: title.into(),
        }
    }

    #[test]
    fn round_trip() {
        let session = Session {
            tabs: vec![
                tab("https://example.com/", "Example Domain"),
                tab("http://localhost:8080/a?b=c#d", "로컬 & 테스트"),
                tab("https://www.rust-lang.org/", ""),
            ],
            active: Some(1),
        };
        assert_eq!(Session::parse(&session.to_text()), Some(session));
    }

    #[test]
    fn capture_skips_blank_and_unsafe_tabs_and_moves_active() {
        let open = [
            ("about:blank", ""),
            ("https://a.example/", "A"),
            ("javascript:alert(1)", "x"),
            ("file:///C:/secret.txt", "f"),
            ("https://b.example/", "B\tline\nbreak"),
        ];
        let session = Session::capture(open.iter().copied(), Some(4));
        assert_eq!(
            session.tabs,
            vec![
                tab("https://a.example/", "A"),
                tab("https://b.example/", "B line break"),
            ]
        );
        assert_eq!(session.active, Some(1));

        // 활성 탭이 빈 탭이면 활성 위치 없음
        let session = Session::capture(open.iter().copied(), Some(0));
        assert_eq!(session.active, None);
        assert_eq!(Session::parse(&session.to_text()).unwrap().active, None);
    }

    #[test]
    fn parse_rejects_unknown_header() {
        assert_eq!(Session::parse(""), None);
        assert_eq!(Session::parse("NOAHSOFT Browser session 2\n"), None);
        assert_eq!(Session::parse("https://example.com/\tExample\n"), None);
    }

    #[test]
    fn parse_tolerates_damage() {
        let text = "\u{feff}NOAHSOFT Browser session 1\r\n\
                    active 7\r\n\
                    https://ok.example/\tOK\r\n\
                    data:text/html,<script>\tbad\r\n\
                    \r\n\
                    garbage line\r\n\
                    https://no-title.example/\r\n";
        let session = Session::parse(text).unwrap();
        assert_eq!(
            session.tabs,
            vec![
                tab("https://ok.example/", "OK"),
                tab("https://no-title.example/", ""),
            ]
        );
        assert_eq!(session.active, None, "범위를 벗어난 활성 위치는 버린다");
    }

    #[test]
    fn limits_tab_count_and_title_length() {
        let urls: Vec<String> = (0..MAX_TABS + 10)
            .map(|i| format!("https://example.com/{i}"))
            .collect();
        let long_title = "가".repeat(MAX_TITLE_CHARS + 50);
        let session = Session::capture(
            urls.iter().map(|u| (u.as_str(), long_title.as_str())),
            Some(MAX_TABS + 5),
        );
        assert_eq!(session.tabs.len(), MAX_TABS);
        assert_eq!(session.active, None);
        assert_eq!(session.tabs[0].title.chars().count(), MAX_TITLE_CHARS);
    }

    #[test]
    fn save_and_load_file() {
        let dir = std::env::temp_dir().join(format!("noah-session-test-{}", std::process::id()));
        let path = dir.join("session.txt");
        assert_eq!(Session::load(&path).unwrap(), None, "파일이 없으면 None");

        let session = Session {
            tabs: vec![tab("https://example.com/", "Example")],
            active: Some(0),
        };
        session.save(&path).unwrap();
        // 덮어쓰기
        let updated = Session {
            tabs: vec![
                tab("https://example.org/", "Org"),
                tab("https://example.net/", "Net"),
            ],
            active: Some(1),
        };
        updated.save(&path).unwrap();
        assert_eq!(Session::load(&path).unwrap(), Some(updated));
        assert!(!path.with_extension("txt.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
