//! The app's built-in test pages: each lives at an `.invalid` address,
//! which never resolves, so only the app's own loader shows a page there.
//! Pure, so it is tested on any host.

use crate::pencil_event::{PENCIL_TEST_HTML, PENCIL_TEST_URL};

/// The keyboard and trackpad test page's address.
pub const KEYBOARD_TEST_URL: &str = "https://keyboard-test.zephium.invalid/";

/// The keyboard and trackpad test page, loaded from the app itself.
pub const KEYBOARD_TEST_HTML: &str = include_str!("../test-pages/keyboard.html");

/// The event the keyboard test page hears when the browser took a
/// shortcut; no other page gets it.
pub const SHORTCUT_EVENT: &str = "zephium-shortcut";

/// The built-in page at `url`, if it is one.
pub fn builtin_html(url: &str) -> Option<&'static str> {
    match url {
        PENCIL_TEST_URL => Some(PENCIL_TEST_HTML),
        KEYBOARD_TEST_URL => Some(KEYBOARD_TEST_HTML),
        _ => None,
    }
}

/// The script that tells the keyboard test page the browser took shortcut
/// `id` (titled `title`) on the keys `input` and `modifiers` (UIKit's
/// flags; none when the shortcut came from a menu), so the page can check
/// that those keys did not reach it too.
pub fn shortcut_script(id: &str, title: &str, input: Option<&str>, modifiers: isize) -> String {
    let detail = serde_json::json!({
        "id": id,
        "title": title,
        "input": input,
        "modifiers": modifiers,
    });
    format!(
        "window.dispatchEvent(new CustomEvent({}, {{ detail: Object.freeze({detail}) }}));",
        serde_json::Value::from(SHORTCUT_EVENT)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_pages_cases() {
        // (url, is built in)
        let cases = [
            (PENCIL_TEST_URL, true),
            (KEYBOARD_TEST_URL, true),
            ("https://keyboard-test.zephium.invalid/other", false),
            ("https://keyboard-test.zephium.invalid", false),
            ("https://example.com/", false),
            ("", false),
        ];
        for (url, built_in) in cases {
            assert_eq!(builtin_html(url).is_some(), built_in, "{url}");
        }
        assert_ne!(
            builtin_html(PENCIL_TEST_URL),
            builtin_html(KEYBOARD_TEST_URL)
        );
    }

    #[test]
    fn keyboard_page_is_self_contained_and_listens() {
        assert!(
            KEYBOARD_TEST_URL.starts_with("https://") && KEYBOARD_TEST_URL.contains(".invalid/")
        );
        let html = KEYBOARD_TEST_HTML.to_ascii_lowercase();
        for listened in [
            SHORTCUT_EVENT,
            "keydown",
            "keyup",
            "pointermove",
            "wheel",
            "gesturechange",
            "contextmenu",
        ] {
            assert!(
                html.contains(listened),
                "the test page never hears {listened}"
            );
        }
        for external in [
            "src=\"http",
            "href=\"http:",
            "url(http",
            "@import",
            "<link",
            "<script src",
        ] {
            assert!(!html.contains(external), "the test page loads {external}");
        }
    }

    #[test]
    fn shortcut_script_escapes_its_values() {
        let script = shortcut_script(
            "new-tab",
            "New \"Tab\" </script>",
            Some("t"),
            crate::shortcuts::COMMAND,
        );
        assert!(script.starts_with("window.dispatchEvent(new CustomEvent(\"zephium-shortcut\""));
        assert!(script.contains(r#""id":"new-tab""#));
        assert!(script.contains(r#"New \"Tab\""#));
        assert!(script.contains(r#""input":"t""#));
        assert!(script.contains(&format!(r#""modifiers":{}"#, 1 << 20)));
        let from_menu = shortcut_script("reload", "Reload Page", None, 0);
        assert!(from_menu.contains(r#""input":null"#));
        assert!(!script.contains("__TAURI"));
    }
}
