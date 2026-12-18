//! HTML sanitization for Email bodies (PRODUCT.md C10, DESIGN.md).
//!
//! Email HTML renders with no script, no form, and no remote image. Every
//! tag and attribute not on a conservative allowlist is removed, and every
//! `<img>` tag (remote or otherwise) is stripped so opening an Email never
//! makes an outbound network request or leaks a read receipt.

use std::collections::HashSet;

use ammonia::Builder;
use regex::Regex;
use std::sync::LazyLock;

/// Tags whose entire subtree (tags and text inside) is dropped completely.
const CLEAN_CONTENT_TAGS: &[&str] = &[
    "script", "style", "iframe", "object", "embed", "applet", "svg", "math", "template", "noscript", "head", "title",
];

/// Inline CSS `url(...)` patterns that could trigger remote fetches or active schemes.
static CSS_URL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)url\s*\([^)]*\)"#).expect("CSS url() pattern is valid"));

/// Sanitize an Email's HTML body.
///
/// Guarantees (PRODUCT.md C10):
/// - Zero `<script>`, `<iframe>`, `<form>`, `<input>`, `<button>`, `<textarea>`,
///   `<select>`, `<object>`, `<embed>`, `<style>`, `<link>`, `<meta>`, `<base>`,
///   or `<img>` tags survive.
/// - Zero `on*` event handler attributes, `srcset`, `background`, or `style`
///   attributes survive (style is stripped wholesale so neither CSS `url(...)`
///   nor CSS exfiltration can survive).
/// - Zero `javascript:`, `vbscript:`, or `data:` URLs survive; links allow only
///   `http`, `https`, and `mailto`.
pub fn sanitize_html(raw_html: &str) -> String {
    if raw_html.trim().is_empty() {
        return String::new();
    }

    let mut builder = Builder::default();
    builder
        .rm_tags(&["img", "map", "area", "form"])
        .add_clean_content_tags(CLEAN_CONTENT_TAGS)
        .rm_generic_attributes(&["title"])
        .url_schemes(HashSet::from(["http", "https", "mailto"]))
        .link_rel(Some("noopener noreferrer nofollow"))
        .strip_comments(true)
        .attribute_filter(|element, attribute, value| {
            // Defense in depth: reject any non-http/https/mailto href, any
            // protocol-relative `//` url, or any attribute on `<img>`.
            if element.eq_ignore_ascii_case("img") {
                return None;
            }
            if attribute.eq_ignore_ascii_case("href") {
                let trimmed = value.trim_matches(|c: char| c.is_ascii_control() || c.is_ascii_whitespace());
                let lower = trimmed.to_ascii_lowercase();
                if lower.starts_with("javascript:")
                    || lower.starts_with("vbscript:")
                    || lower.starts_with("data:")
                    || lower.starts_with("//")
                {
                    return None;
                }
            }
            if attribute.eq_ignore_ascii_case("background")
                || attribute.eq_ignore_ascii_case("srcset")
                || attribute.eq_ignore_ascii_case("style")
                || attribute.to_ascii_lowercase().starts_with("on")
            {
                return None;
            }
            Some(value.into())
        });

    let cleaned = builder.clean(raw_html).to_string();

    // Belt-and-suspenders pass: strip any residual CSS `url(...)` sequences that
    // could appear in malformed text/attributes.
    CSS_URL_RE.replace_all(&cleaned, "").into_owned()
}

/// Extract readable plain text from HTML when an Email provides only an HTML
/// part (or when extracting codes/links from raw HTML).
pub fn html_to_clean_text(html: &str) -> String {
    mail_parser::html_to_text(html)
}
