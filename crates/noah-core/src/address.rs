//! 주소창 입력 해석.
//!
//! 입력을 다음 중 하나로 변환한다.
//! - 명시적 `http://` / `https://` URL → 그대로 사용
//! - `about:blank`
//! - 호스트처럼 보이는 입력 (`example.com`, `localhost:3000`, `127.0.0.1/path`)
//!   → 도메인은 `https://`, `localhost`/IP 리터럴은 `http://` 를 붙인다
//! - `c:` 로 시작하는 입력 → 나머지를 질문으로 ChatGPT 에 전달 (`c: 오늘 날씨`)
//! - 그 외 → 검색 URL (기본: Google)
//!
//! 보안: `javascript:`, `file:`, `data:`, `vbscript:` 등 http(s) 이외의 스킴은
//! 주소창에서 차단한다 (self-XSS, 로컬 파일 노출 방지). 필요해지면 명시적 허용 목록으로 확장한다.

use std::fmt;

/// 기본 검색 URL 템플릿. `{query}` 가 인코딩된 검색어로 치환된다.
pub const DEFAULT_SEARCH_TEMPLATE: &str = "https://www.google.com/search?q={query}";

/// `c:` 접두어 입력을 보낼 ChatGPT URL 템플릿.
pub const GPT_TEMPLATE: &str = "https://chatgpt.com/?q={query}";
/// 질문 없이 `c:` 만 입력했을 때 여는 주소.
const GPT_HOME: &str = "https://chatgpt.com/";
/// GPT 로 보내는 접두어 (대소문자 무시).
const GPT_PREFIX: &str = "c:";

const QUERY_PLACEHOLDER: &str = "{query}";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddressError {
    Empty,
    /// 허용되지 않은 스킴 (소문자로 정규화됨).
    BlockedScheme(String),
    /// URL 에 공백이나 제어 문자가 포함됨.
    InvalidCharacters,
    /// 검색 템플릿이 https 가 아니거나 `{query}` 가 없음.
    InvalidSearchTemplate,
}

impl fmt::Display for AddressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AddressError::Empty => f.write_str("주소가 비어 있습니다"),
            AddressError::BlockedScheme(s) => {
                write!(f, "보안 정책상 '{s}:' 주소는 주소창에서 열 수 없습니다")
            }
            AddressError::InvalidCharacters => f.write_str("주소에 허용되지 않는 문자가 있습니다"),
            AddressError::InvalidSearchTemplate => {
                f.write_str("검색 엔진 설정이 올바르지 않습니다")
            }
        }
    }
}

impl std::error::Error for AddressError {}

/// 주소창 입력을 이동할 URL 로 변환한다.
pub fn resolve(input: &str, search_template: &str) -> Result<String, AddressError> {
    let s = input.trim();
    if s.is_empty() {
        return Err(AddressError::Empty);
    }
    if s.eq_ignore_ascii_case("about:blank") {
        return Ok("about:blank".to_owned());
    }
    if let Some(question) = gpt_question(s) {
        return if question.is_empty() {
            Ok(GPT_HOME.to_owned())
        } else {
            search_url(question, GPT_TEMPLATE)
        };
    }

    if let Some(scheme) = explicit_scheme(s) {
        let scheme = scheme.to_ascii_lowercase();
        return match scheme.as_str() {
            "http" | "https" => {
                if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
                    Err(AddressError::InvalidCharacters)
                } else {
                    Ok(s.to_owned())
                }
            }
            _ => Err(AddressError::BlockedScheme(scheme)),
        };
    }

    if let Some(host) = host_like(s) {
        let scheme = if is_local_host(host) { "http" } else { "https" };
        return Ok(format!("{scheme}://{s}"));
    }

    search_url(s, search_template)
}

/// `c:` 접두어 뒤의 질문. `C:\\Windows`, `c:/x` 처럼 드라이브 경로로 보이면 `None`
/// (로컬 경로를 외부 서비스로 보내지 않고, 기존처럼 `c:` 스킴으로 차단되게 한다).
fn gpt_question(s: &str) -> Option<&str> {
    let prefix = s.get(..GPT_PREFIX.len())?;
    if !prefix.eq_ignore_ascii_case(GPT_PREFIX) {
        return None;
    }
    let rest = &s[GPT_PREFIX.len()..];
    if rest.starts_with(['\\', '/']) {
        return None;
    }
    Some(rest.trim())
}

/// 허용된 내비게이션 URL 인가 (새 창 요청 등 웹페이지가 넘긴 URL 검증용).
pub fn is_allowed_navigation(url: &str) -> bool {
    if url.eq_ignore_ascii_case("about:blank") {
        return true;
    }
    match explicit_scheme(url) {
        Some(scheme) => scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"),
        None => false,
    }
}

/// 검색어를 검색 URL 로 만든다.
pub fn search_url(query: &str, template: &str) -> Result<String, AddressError> {
    if !template.starts_with("https://") || !template.contains(QUERY_PLACEHOLDER) {
        return Err(AddressError::InvalidSearchTemplate);
    }
    Ok(template.replace(QUERY_PLACEHOLDER, &encode_query_component(query)))
}

/// `scheme:` 접두어를 찾는다. `localhost:3000` 처럼 콜론 뒤가 포트 번호면 스킴으로 보지 않는다.
fn explicit_scheme(s: &str) -> Option<&str> {
    let colon = s.find(':')?;
    let (scheme, rest) = (&s[..colon], &s[colon + 1..]);
    let mut chars = scheme.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic()
        || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return None;
    }
    // host:port[/...] 형태인지 확인
    let port_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    if port_len > 0 {
        let after = &rest[port_len..];
        if after.is_empty() || after.starts_with(['/', '?', '#']) {
            return None;
        }
    }
    Some(scheme)
}

/// 호스트처럼 보이면 호스트 부분(포트 제외)을 돌려준다.
fn host_like(s: &str) -> Option<&str> {
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let authority_end = s.find(['/', '?', '#']).unwrap_or(s.len());
    let authority = &s[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        // 사용자 정보가 포함된 입력(`user@host`)은 피싱에 악용되므로 URL 로 추정하지 않는다.
        return None;
    }

    // IPv6 리터럴 [::1]:8080
    if let Some(rest) = authority.strip_prefix('[') {
        let close = rest.find(']')?;
        let after = &rest[close + 1..];
        if !(after.is_empty() || is_port_suffix(after)) {
            return None;
        }
        let inner = &rest[..close];
        if inner.is_empty()
            || !inner
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
        {
            return None;
        }
        return Some(&authority[..close + 2]);
    }

    let (host, port) = match authority.rfind(':') {
        Some(i) => (&authority[..i], Some(&authority[i..])),
        None => (authority, None),
    };
    if let Some(port) = port {
        if !is_port_suffix(port) {
            return None;
        }
    }
    if host.is_empty()
        || !host
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '.' | '_'))
    {
        return None;
    }
    if host.eq_ignore_ascii_case("localhost") {
        return Some(host);
    }
    // 점이 있고, 빈 레이블이 없어야 한다 (예: "a..b", ".com", "foo.")
    if host.contains('.') && host.split('.').all(|label| !label.is_empty()) {
        return Some(host);
    }
    None
}

fn is_port_suffix(s: &str) -> bool {
    match s.strip_prefix(':') {
        Some(digits) => {
            !digits.is_empty()
                && digits.len() <= 5
                && digits.bytes().all(|b| b.is_ascii_digit())
                && digits.parse::<u32>().is_ok_and(|p| p <= 65535)
        }
        None => false,
    }
}

fn is_local_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host.starts_with('[') || is_ipv4(host)
}

fn is_ipv4(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 3 && p.parse::<u8>().is_ok())
}

/// `application/x-www-form-urlencoded` 방식으로 검색어를 인코딩한다.
fn encode_query_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0f) as usize] as char);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(s: &str) -> Result<String, AddressError> {
        resolve(s, DEFAULT_SEARCH_TEMPLATE)
    }

    #[test]
    fn explicit_urls_pass_through() {
        assert_eq!(
            r("https://example.com/a?b=c").unwrap(),
            "https://example.com/a?b=c"
        );
        assert_eq!(r("  http://example.com  ").unwrap(), "http://example.com");
        assert_eq!(r("HTTPS://Example.com").unwrap(), "HTTPS://Example.com");
        assert_eq!(r("about:blank").unwrap(), "about:blank");
        assert_eq!(r("ABOUT:BLANK").unwrap(), "about:blank");
    }

    #[test]
    fn dangerous_schemes_blocked() {
        for (input, scheme) in [
            ("javascript:alert(1)", "javascript"),
            ("JavaScript:alert(1)", "javascript"),
            ("file:///C:/Windows/win.ini", "file"),
            ("data:text/html,<script>alert(1)</script>", "data"),
            ("vbscript:msgbox", "vbscript"),
            ("about:settings", "about"),
            ("edge://settings", "edge"),
            ("ms-settings:privacy", "ms-settings"),
        ] {
            assert_eq!(
                r(input),
                Err(AddressError::BlockedScheme(scheme.into())),
                "{input}"
            );
        }
    }

    #[test]
    fn url_with_whitespace_rejected() {
        assert_eq!(
            r("https://exa mple.com"),
            Err(AddressError::InvalidCharacters)
        );
    }

    #[test]
    fn host_like_inputs_get_scheme() {
        assert_eq!(r("example.com").unwrap(), "https://example.com");
        assert_eq!(
            r("example.com/path?q=1").unwrap(),
            "https://example.com/path?q=1"
        );
        assert_eq!(
            r("sub.example.co.kr:8443").unwrap(),
            "https://sub.example.co.kr:8443"
        );
        assert_eq!(r("localhost").unwrap(), "http://localhost");
        assert_eq!(r("localhost:3000").unwrap(), "http://localhost:3000");
        assert_eq!(
            r("localhost:3000/api").unwrap(),
            "http://localhost:3000/api"
        );
        assert_eq!(r("127.0.0.1:8080").unwrap(), "http://127.0.0.1:8080");
        assert_eq!(r("[::1]:8080/x").unwrap(), "http://[::1]:8080/x");
        assert_eq!(r("네이버.com").unwrap(), "https://네이버.com");
    }

    #[test]
    fn non_hosts_become_search() {
        assert_eq!(
            r("rust lang").unwrap(),
            "https://www.google.com/search?q=rust+lang"
        );
        assert_eq!(r("hello").unwrap(), "https://www.google.com/search?q=hello");
        assert_eq!(r("foo.").unwrap(), "https://www.google.com/search?q=foo.");
        assert_eq!(r("a..b").unwrap(), "https://www.google.com/search?q=a..b");
        assert_eq!(
            r("c++ & rust").unwrap(),
            "https://www.google.com/search?q=c%2B%2B+%26+rust"
        );
        assert_eq!(
            r("한글").unwrap(),
            "https://www.google.com/search?q=%ED%95%9C%EA%B8%80"
        );
        assert_eq!(
            r("what is 1:2").unwrap(),
            "https://www.google.com/search?q=what+is+1%3A2"
        );
        // 사용자 정보가 포함된 입력은 URL 로 추정하지 않음
        assert_eq!(
            r("user@evil.com").unwrap(),
            "https://www.google.com/search?q=user%40evil.com"
        );
        // 범위를 넘는 포트
        assert_eq!(
            r("example.com:99999").unwrap(),
            "https://www.google.com/search?q=example.com%3A99999"
        );
    }

    #[test]
    fn c_prefix_goes_to_gpt() {
        assert_eq!(
            r("c: 오늘 날씨").unwrap(),
            "https://chatgpt.com/?q=%EC%98%A4%EB%8A%98+%EB%82%A0%EC%94%A8"
        );
        assert_eq!(
            r("c:rust 소유권").unwrap(),
            "https://chatgpt.com/?q=rust+%EC%86%8C%EC%9C%A0%EA%B6%8C"
        );
        assert_eq!(
            r("C: what is 1+1?").unwrap(),
            "https://chatgpt.com/?q=what+is+1%2B1%3F"
        );
        assert_eq!(r("  c:   ").unwrap(), "https://chatgpt.com/");
        assert_eq!(r("c:").unwrap(), "https://chatgpt.com/");
    }

    #[test]
    fn drive_paths_are_not_sent_to_gpt() {
        assert_eq!(
            r(r"C:\Windows\win.ini"),
            Err(AddressError::BlockedScheme("c".into()))
        );
        assert_eq!(r("c:/Users"), Err(AddressError::BlockedScheme("c".into())));
        // c 로 시작하는 다른 입력은 영향 없음
        assert_eq!(r("cat").unwrap(), "https://www.google.com/search?q=cat");
        assert_eq!(
            r("chrome://settings"),
            Err(AddressError::BlockedScheme("chrome".into()))
        );
    }

    #[test]
    fn empty_input_rejected() {
        assert_eq!(r("   "), Err(AddressError::Empty));
    }

    #[test]
    fn search_template_must_be_https_with_placeholder() {
        assert_eq!(
            resolve("x", "http://search.example/?q={query}"),
            Err(AddressError::InvalidSearchTemplate)
        );
        assert_eq!(
            resolve("x", "https://search.example/"),
            Err(AddressError::InvalidSearchTemplate)
        );
        assert_eq!(
            resolve("x y", "https://search.example/?q={query}").unwrap(),
            "https://search.example/?q=x+y"
        );
    }

    #[test]
    fn allowed_navigation() {
        assert!(is_allowed_navigation("https://example.com"));
        assert!(is_allowed_navigation("http://example.com"));
        assert!(is_allowed_navigation("about:blank"));
        assert!(!is_allowed_navigation("javascript:alert(1)"));
        assert!(!is_allowed_navigation("file:///etc/passwd"));
        assert!(!is_allowed_navigation("example.com"));
        assert!(!is_allowed_navigation(""));
    }
}
