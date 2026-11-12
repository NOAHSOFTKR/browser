//! 페이지 안에서 실행하는 스크립트, CDP(DevTools Protocol) 인자, 그리고 그 결과의 해석.
//!
//! 스크립트는 페이지의 DOM 을 바꾸지 않는다 (스크롤과 포커스 이동은 예외).
//! 결과는 웹페이지가 만든 값이므로 여기서 형식을 엄격하게 확인한다.

use serde_json::{json, Value};

pub const SCREENSHOT_MIME: &str = "image/jpeg";

/// 보이는 상호작용 요소(링크, 버튼, 입력란 등)를 최대 200개까지 나열한다.
/// 각 항목의 `selector` 는 `browser_click` / `browser_type` 에 그대로 넘길 수 있는 CSS 선택자다.
/// 입력란의 값은 돌려주지 않는다 (비밀번호 등).
pub const LIST_ELEMENTS_JS: &str = r#"(function () {
  function path(el) {
    if (el.id && document.querySelectorAll('#' + CSS.escape(el.id)).length === 1) {
      return '#' + CSS.escape(el.id);
    }
    var parts = [];
    while (el && el.nodeType === 1 && el !== document.documentElement) {
      if (el === document.body) { parts.unshift('body'); break; }
      var n = 1, s = el;
      while ((s = s.previousElementSibling)) { if (s.tagName === el.tagName) n++; }
      parts.unshift(el.tagName.toLowerCase() + ':nth-of-type(' + n + ')');
      el = el.parentElement;
    }
    return parts.join(' > ');
  }
  var out = [];
  var els = document.querySelectorAll(
    'a[href], button, input, textarea, select, [role="button"], [role="link"], [onclick], ' +
    '[contenteditable=""], [contenteditable="true"]');
  for (var i = 0; i < els.length && out.length < 200; i++) {
    var e = els[i], r = e.getBoundingClientRect();
    if (r.width === 0 || r.height === 0) continue;
    var style = getComputedStyle(e);
    if (style.visibility === 'hidden' || style.display === 'none') continue;
    var type = (e.getAttribute('type') || '').toLowerCase();
    if (type === 'hidden') continue;
    var label = e.innerText || e.getAttribute('aria-label') || e.getAttribute('placeholder') ||
      e.getAttribute('title') || e.getAttribute('name') || e.getAttribute('alt') ||
      ((type === 'submit' || type === 'button') ? e.value : '') || '';
    var item = {
      selector: path(e),
      tag: e.tagName.toLowerCase(),
      text: String(label).trim().replace(/\s+/g, ' ').slice(0, 80)
    };
    if (type) item.type = type;
    if (e.tagName === 'A') item.href = String(e.href).slice(0, 200);
    if (e.disabled) item.disabled = true;
    out.push(item);
  }
  return out;
})()"#;

const LOCATE_JS: &str = r#"(function (sel) {
  var el;
  try { el = document.querySelector(sel); } catch (e) { return 'error:invalid CSS selector'; }
  if (!el) return 'error:no element matches the selector';
  el.scrollIntoView({ block: 'center', inline: 'center' });
  var r = el.getBoundingClientRect();
  if (r.width === 0 || r.height === 0) return 'error:the element is not visible';
  return Math.round(r.left + r.width / 2) + ',' + Math.round(r.top + r.height / 2);
})"#;

const FOCUS_JS: &str = r#"(function (sel, clear) {
  var el;
  try { el = document.querySelector(sel); } catch (e) { return 'error:invalid CSS selector'; }
  if (!el) return 'error:no element matches the selector';
  el.scrollIntoView({ block: 'center', inline: 'center' });
  el.focus();
  if (document.activeElement !== el) return 'error:the element cannot take keyboard focus';
  if (clear) {
    if (typeof el.select === 'function') el.select();
    else document.execCommand('selectAll');
  }
  return 'ok';
})"#;

/// `Runtime.evaluate` 인자: 화면이 그려지기를 기다린 뒤 `call` (문자열을 돌려주는 식)을 평가한다.
///
/// 탭을 방금 앞으로 가져왔다면 첫 프레임이 그려지기 전의 마우스 입력은 버려질 수 있다.
/// 그래서 프레임 두 번을 기다린다. 창이 다른 창에 완전히 가려져 프레임이 그려지지 않는
/// 경우에도 끝나도록 300ms 타이머와 경쟁시킨다.
fn after_frame(call: &str) -> String {
    let expression = format!(
        "new Promise(function (resolve) {{ \
           var done = false; \
           function finish() {{ if (!done) {{ done = true; resolve({call}); }} }} \
           requestAnimationFrame(function () {{ requestAnimationFrame(finish); }}); \
           setTimeout(finish, 300); \
         }})"
    );
    json!({ "expression": expression, "awaitPromise": true, "returnByValue": true }).to_string()
}

/// 화면이 그려지기를 기다리기만 한다. 결과는 [`parse_ok`] 로 확인한다.
pub fn frame_params() -> String {
    after_frame("'ok'")
}

/// 선택자에 맞는 첫 요소를 화면 안으로 스크롤하고 중심 좌표를 구한다. 결과는 [`parse_point`].
pub fn locate_params(selector: &str) -> String {
    after_frame(&format!("{LOCATE_JS}({})", Value::from(selector)))
}

/// 선택자에 맞는 첫 요소에 포커스를 준다. `clear` 면 기존 내용을 선택해 덮어쓰게 한다.
/// 결과는 [`parse_ok`].
pub fn focus_params(selector: &str, clear: bool) -> String {
    after_frame(&format!("{FOCUS_JS}({}, {clear})", Value::from(selector)))
}

/// `Runtime.evaluate` 결과에서 문자열 값을 꺼낸다. `error:` 로 시작하면 오류다.
fn script_text(result_json: &str) -> Result<String, String> {
    let unexpected = || "The page returned an unexpected result".to_owned();
    let value = serde_json::from_str::<Value>(result_json).map_err(|_| unexpected())?;
    if value.get("exceptionDetails").is_some() {
        return Err("The page script failed".to_owned());
    }
    let text = value
        .pointer("/result/value")
        .and_then(Value::as_str)
        .ok_or_else(unexpected)?;
    match text.strip_prefix("error:") {
        Some(message) => Err(format!("Cannot use the element: {message}")),
        None => Ok(text.to_owned()),
    }
}

/// 뷰포트 크기, 스크롤 위치, 화면 배율을 구한다. 결과는 [`screenshot_params`] 에 넘긴다.
pub fn viewport_params() -> String {
    after_frame("[innerWidth, innerHeight, scrollX, scrollY, devicePixelRatio].join(',')")
}

/// [`viewport_params`] 결과 → `Page.captureScreenshot` 인자.
///
/// 보이는 영역을 CSS 픽셀 크기로 찍는다 (화면 배율이 150% 여도 이미지의 1픽셀이 CSS 1픽셀).
/// 그래야 스크린샷에서 읽은 좌표를 `browser_click` 의 x, y 로 그대로 쓸 수 있다.
/// PNG 보다 작은 JPEG 를 쓴다.
pub fn screenshot_params(viewport_json: &str) -> Result<String, String> {
    let unexpected = || "The page returned an unexpected result".to_owned();
    let text = script_text(viewport_json)?;
    let numbers: Vec<f64> = text
        .split(',')
        .map(|n| n.parse::<f64>().ok().filter(|n| n.is_finite()))
        .collect::<Option<_>>()
        .ok_or_else(unexpected)?;
    let [width, height, x, y, ratio] = numbers[..] else {
        return Err(unexpected());
    };
    let size_ok = |n: f64| (1.0..=16384.0).contains(&n);
    if !size_ok(width) || !size_ok(height) || !(0.1..=10.0).contains(&ratio) || x < 0.0 || y < 0.0 {
        return Err(unexpected());
    }
    Ok(json!({
        "format": "jpeg",
        "quality": 80,
        "clip": { "x": x, "y": y, "width": width, "height": height, "scale": 1.0 / ratio },
    })
    .to_string())
}

/// [`locate_params`] 결과 → 뷰포트 기준 CSS 픽셀 좌표.
pub fn parse_point(result_json: &str) -> Result<(i32, i32), String> {
    let text = script_text(result_json)?;
    text.split_once(',')
        .and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?)))
        .ok_or_else(|| "The page returned an unexpected result".to_owned())
}

/// [`frame_params`] / [`focus_params`] 결과 확인.
pub fn parse_ok(result_json: &str) -> Result<(), String> {
    match script_text(result_json)?.as_str() {
        "ok" => Ok(()),
        _ => Err("The page returned an unexpected result".to_owned()),
    }
}

/// `Input.dispatchMouseEvent` 인자. `kind` 는 `mouseMoved` / `mousePressed` / `mouseReleased`.
pub fn mouse_params(kind: &str, x: i32, y: i32) -> String {
    let moved = kind == "mouseMoved";
    json!({
        "type": kind,
        "x": x,
        "y": y,
        "button": if moved { "none" } else { "left" },
        "clickCount": if moved { 0 } else { 1 },
    })
    .to_string()
}

/// `Input.insertText` 인자.
pub fn insert_text_params(text: &str) -> String {
    json!({ "text": text }).to_string()
}

/// `Input.dispatchKeyEvent` 인자 (Enter 키).
pub fn enter_key_params(down: bool) -> String {
    let mut params = json!({
        "type": if down { "keyDown" } else { "keyUp" },
        "key": "Enter",
        "code": "Enter",
        "windowsVirtualKeyCode": 13,
        "nativeVirtualKeyCode": 13,
    });
    if down {
        params["text"] = Value::from("\r");
    }
    params.to_string()
}

/// `Page.captureScreenshot` 결과에서 base64 이미지 데이터를 꺼낸다.
pub fn parse_screenshot(result_json: &str) -> Result<String, String> {
    serde_json::from_str::<Value>(result_json)
        .ok()
        .and_then(|v| v.get("data").and_then(Value::as_str).map(str::to_owned))
        .filter(|data| !data.is_empty())
        .ok_or_else(|| "The browser returned no screenshot data".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Runtime.evaluate` 가 문자열을 돌려줄 때의 결과 모양.
    fn evaluated(text: &str) -> String {
        json!({ "result": { "type": "string", "value": text } }).to_string()
    }

    #[test]
    fn selector_is_embedded_as_a_string_literal() {
        let selector = "a[title=\"x\"]\\'); alert(1); ('";
        let params: Value = serde_json::from_str(&locate_params(selector)).unwrap();
        assert_eq!(params["awaitPromise"], true);
        let expression = params["expression"].as_str().unwrap();
        // 따옴표와 역슬래시가 이스케이프되어 선택자가 스크립트 문법을 벗어나지 못한다.
        assert!(expression.contains(&Value::from(selector).to_string()));

        let params: Value = serde_json::from_str(&focus_params("#q", true)).unwrap();
        let expression = params["expression"].as_str().unwrap();
        assert!(expression.contains(r##"("#q", true)"##));
    }

    #[test]
    fn point_results() {
        assert_eq!(parse_point(&evaluated("120,45")), Ok((120, 45)));
        assert_eq!(parse_point(&evaluated("-3,0")), Ok((-3, 0)));
        assert!(
            parse_point(&evaluated("error:no element matches the selector"))
                .unwrap_err()
                .contains("no element matches")
        );
        let exception = r#"{"result":{"type":"object"},"exceptionDetails":{"text":"x"}}"#;
        for bad in [
            evaluated("abc"),
            evaluated("1,"),
            r#"{"result":{"type":"number","value":5}}"#.to_owned(),
            exception.to_owned(),
            "\"120,45\"".to_owned(),
            "not json".to_owned(),
        ] {
            assert!(parse_point(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn focus_results() {
        assert_eq!(parse_ok(&evaluated("ok")), Ok(()));
        assert!(parse_ok(&evaluated("error:the element cannot take keyboard focus")).is_err());
        assert!(parse_ok(&evaluated("yes")).is_err());
        assert!(serde_json::from_str::<Value>(&frame_params()).is_ok());
    }

    #[test]
    fn cdp_params_are_valid_json() {
        let v: Value = serde_json::from_str(&mouse_params("mousePressed", 10, 20)).unwrap();
        assert_eq!(v["button"], "left");
        assert_eq!(v["clickCount"], 1);
        let v: Value = serde_json::from_str(&mouse_params("mouseMoved", 10, 20)).unwrap();
        assert_eq!(v["button"], "none");

        let v: Value = serde_json::from_str(&insert_text_params("a\"b\n한글")).unwrap();
        assert_eq!(v["text"], "a\"b\n한글");

        let down: Value = serde_json::from_str(&enter_key_params(true)).unwrap();
        assert_eq!(down["type"], "keyDown");
        assert_eq!(down["text"], "\r");
        let up: Value = serde_json::from_str(&enter_key_params(false)).unwrap();
        assert!(up.get("text").is_none());
    }

    #[test]
    fn screenshot_is_clipped_to_the_viewport_in_css_pixels() {
        let params = screenshot_params(&evaluated("1055,578,0,1200.5,1.5")).unwrap();
        let v: Value = serde_json::from_str(&params).unwrap();
        assert_eq!(v["format"], "jpeg");
        assert_eq!(v["clip"]["width"], 1055.0);
        assert_eq!(v["clip"]["height"], 578.0);
        assert_eq!(v["clip"]["y"], 1200.5);
        assert!((v["clip"]["scale"].as_f64().unwrap() - 1.0 / 1.5).abs() < 1e-9);

        for bad in [
            "1055,578,0,0",
            "1055,578,0,0,1.5,9",
            "0,578,0,0,1",
            "1055,578,0,0,0",
            "1055,578,0,0,NaN",
            "a,b,c,d,e",
            "99999,578,0,0,1",
        ] {
            assert!(screenshot_params(&evaluated(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn screenshot_data() {
        assert_eq!(
            parse_screenshot(r#"{"data":"QUJD"}"#),
            Ok("QUJD".to_owned())
        );
        assert!(parse_screenshot(r#"{"data":""}"#).is_err());
        assert!(parse_screenshot("{}").is_err());
    }
}
