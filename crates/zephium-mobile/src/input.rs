//! Turns what the person typed in the address field into a URL to load.

use url::Url;

use crate::contract::SearchEngine;

/// Longest input accepted, in bytes; longer text is cut before searching.
const MAX_INPUT: usize = 8 * 1024;

/// A web URL for `input`: the URL itself when it is an http(s) address or a
/// bare host, else a search on `engine`. Other schemes (`javascript:`,
/// `file:`, `data:`) are searched for, never loaded.
pub fn resolve(input: &str, engine: SearchEngine) -> String {
    let text = truncate(input.trim(), MAX_INPUT);
    if let Some(url) = as_web_url(text) {
        return url;
    }
    search_url(text, engine)
}

fn as_web_url(text: &str) -> Option<String> {
    if text.is_empty() || text.chars().any(char::is_whitespace) {
        return None;
    }
    if let Ok(url) = Url::parse(text) {
        if matches!(url.scheme(), "http" | "https") && url.host().is_some() {
            return Some(url.into());
        }
        // "localhost:8080" parses with the scheme "localhost"; fall through.
        if !text.contains("//") && looks_like_host(text) {
            return Url::parse(&format!("http://{text}")).ok().map(Into::into);
        }
        return None;
    }
    if looks_like_host(text) {
        return Url::parse(&format!("https://{text}")).ok().map(Into::into);
    }
    None
}

fn looks_like_host(text: &str) -> bool {
    let host = text.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.rsplit_once(':').map_or(host, |(h, port)| {
        if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) {
            h
        } else {
            host
        }
    });
    host == "localhost"
        || (host.contains('.')
            && !host.starts_with('.')
            && !host.ends_with('.')
            && host
                .chars()
                .all(|c| c.is_alphanumeric() || c == '.' || c == '-'))
}

fn search_url(text: &str, engine: SearchEngine) -> String {
    let base = match engine {
        SearchEngine::Duckduckgo => "https://duckduckgo.com/",
        SearchEngine::Google => "https://www.google.com/search",
    };
    let mut url = Url::parse(base).expect("search base URL is valid");
    url.query_pairs_mut().append_pair("q", text);
    url.into()
}

fn truncate(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_cases() {
        let ddg = SearchEngine::Duckduckgo;
        let cases = [
            (
                "full https URL",
                "https://example.com/a?b=1",
                ddg,
                "https://example.com/a?b=1",
            ),
            ("bare host", "example.com", ddg, "https://example.com/"),
            (
                "host and path",
                "  example.com/docs  ",
                ddg,
                "https://example.com/docs",
            ),
            (
                "localhost with port",
                "localhost:8080",
                ddg,
                "http://localhost:8080/",
            ),
            (
                "words",
                "rust tauri ios",
                ddg,
                "https://duckduckgo.com/?q=rust+tauri+ios",
            ),
            (
                "google",
                "what is wry",
                SearchEngine::Google,
                "https://www.google.com/search?q=what+is+wry",
            ),
            (
                "javascript is searched",
                "javascript:alert(1)",
                ddg,
                "https://duckduckgo.com/?q=javascript%3Aalert%281%29",
            ),
            (
                "file is searched",
                "file:///etc/passwd",
                ddg,
                "https://duckduckgo.com/?q=file%3A%2F%2F%2Fetc%2Fpasswd",
            ),
            (
                "single word",
                "zephium",
                ddg,
                "https://duckduckgo.com/?q=zephium",
            ),
            ("empty", "   ", ddg, "https://duckduckgo.com/?q="),
        ];
        for (name, input, engine, expected) in cases {
            assert_eq!(resolve(input, engine), expected, "{name}");
        }
    }

    #[test]
    fn long_input_is_cut_on_a_char_boundary() {
        let long = "é".repeat(MAX_INPUT);
        let url = resolve(&long, SearchEngine::Duckduckgo);
        assert!(url.len() < MAX_INPUT * 4);
        assert!(Url::parse(&url).is_ok());
    }
}
