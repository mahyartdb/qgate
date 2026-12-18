//! FreeRail-inspired ranked code and link extraction from Email bodies
//! (PRODUCT.md, FreeRail row).
//!
//! Extracts verification/OTP codes ranked by proximity to authentication
//! keywords while filtering common false positives (years, currency amounts,
//! phone numbers, encoding boilerplate), and extracts links ranked by role
//! (verification and password reset ahead of general links, unsubscribe last).

use std::collections::{HashMap, HashSet};

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;
use url::Url;

/// A verification or OTP code extracted from an Email, with its ranking score
/// and surrounding snippet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedCode {
    pub code: String,
    pub score: i32,
    pub context: String,
}

/// Link classification, ordered from highest actionability to lowest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkKind {
    Verification,
    Reset,
    Other,
    Unsubscribe,
}

impl LinkKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Verification => "verification",
            Self::Reset => "reset",
            Self::Other => "other",
            Self::Unsubscribe => "unsubscribe",
        }
    }

    pub const fn rank(self) -> i32 {
        match self {
            Self::Verification => 400,
            Self::Reset => 300,
            Self::Other => 100,
            Self::Unsubscribe => 10,
        }
    }
}

/// A link extracted from an Email's HTML `<a>` tags or plain text body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedLink {
    pub url: String,
    pub kind: String,
    pub label: String,
    pub score: i32,
}

/// Words that strongly indicate a nearby number or token is an OTP / verification code.
const CODE_KEYWORDS: &[&str] = &[
    "code",
    "verification",
    "verify",
    "otp",
    "pin",
    "passcode",
    "security",
    "confirm",
    "token",
    "one-time",
    "one time",
    "expires",
    "login",
    "2fa",
    "two-factor",
    "authentication",
    "pass",
];

/// Known standards/encoding/boilerplate alphanumeric tokens that are never OTPs.
const BOILERPLATE_ALNUM: &[&str] = &[
    "UTF8", "UTF16", "USASCII", "BASE64", "SHA256", "SHA512", "SHA1", "HTML5", "CSS3", "RFC5322", "HTTP2", "TLS12",
    "TLS13", "ISO8601", "ISO88591", "MIME1", "QUOTED", "GMAIL", "OUTLOOK", "HTTP", "HTTPS",
];

/// Numeric code pattern: 4-8 digits, or 3+3 / 3+4 separated by `-` or space, or 2+2+2 separated by `-` or space.
static NUMERIC_CODE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?P<code>[0-9]{2}[- ][0-9]{2}[- ][0-9]{2}|[0-9]{3}[- ][0-9]{3,4}|[0-9]{4,8})")
        .expect("numeric code regex is valid")
});

/// Uppercase alphanumeric code pattern (5-8 alnum chars, or two 2-4 alnum segments joined by `-`).
static ALNUM_CODE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?P<code>[A-Z0-9]{2,4}-[A-Z0-9]{2,4}|[A-Z0-9]{5,8})").expect("alphanumeric code regex is valid")
});

/// HTML anchor tag extractor (`<a ... href="...">label</a>`).
static ANCHOR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<a\b[^>]*?\bhref\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))[^>]*>(.*?)</a>"#)
        .expect("HTML anchor regex is valid")
});

/// HTML tag stripper for cleaning anchor inner text into a readable label.
static HTML_TAG_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]+>").expect("HTML tag regex is valid"));

/// Plain text HTTP/HTTPS URL extractor.
static TEXT_URL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r##"(?i)https?://[^\s<>"'\)\]]+"##).expect("plain text URL regex is valid"));

/// Extract ranked verification/OTP codes from plain text and optional HTML.
///
/// Returns candidates sorted descending by score, deduplicated by normalized
/// code value (keeping the highest score).
pub fn extract_codes(text: &str, html: Option<&str>) -> Vec<ExtractedCode> {
    let html_text = html.map(mail_parser::html_to_text);
    let sources: Vec<&str> = match html_text.as_deref() {
        Some(h) if !text.trim().is_empty() => vec![text, h],
        Some(h) => vec![h],
        None if !text.trim().is_empty() => vec![text],
        None => Vec::new(),
    };

    let mut best_by_code: HashMap<String, ExtractedCode> = HashMap::new();

    for source in sources {
        scan_numeric_codes(source, &mut best_by_code);
        scan_alnum_codes(source, &mut best_by_code);
    }

    let mut results: Vec<ExtractedCode> = best_by_code.into_values().collect();
    results.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.code.cmp(&b.code)));
    results
}

/// Extract and classify links from HTML `<a href="...">` tags and plain text URLs.
///
/// Returns links sorted with `verification` and `reset` links first and
/// `unsubscribe` links last, deduplicated by URL.
pub fn extract_links(text: &str, html: Option<&str>) -> Vec<ExtractedLink> {
    let mut best_by_url: HashMap<String, ExtractedLink> = HashMap::new();

    if let Some(html_body) = html {
        for cap in ANCHOR_RE.captures_iter(html_body) {
            let raw_href = cap
                .get(1)
                .or_else(|| cap.get(2))
                .or_else(|| cap.get(3))
                .map(|m| m.as_str())
                .unwrap_or_default();
            let href = decode_basic_html_entities(raw_href);
            let raw_label = cap.get(4).map(|m| m.as_str()).unwrap_or_default();
            let label = clean_label(&decode_basic_html_entities(&HTML_TAG_RE.replace_all(raw_label, " ")));
            consider_link(&href, &label, true, &mut best_by_url);
        }
    }

    for m in TEXT_URL_RE.find_iter(text) {
        let cleaned = trim_url_trailing_punctuation(m.as_str());
        consider_link(cleaned, "", false, &mut best_by_url);
    }

    let mut results: Vec<ExtractedLink> = best_by_url.into_values().collect();
    results.sort_by(|a, b| {
        let rank_a = kind_rank(&a.kind);
        let rank_b = kind_rank(&b.kind);
        rank_b
            .cmp(&rank_a)
            .then_with(|| b.score.cmp(&a.score))
            .then_with(|| a.url.cmp(&b.url))
    });
    results
}

fn scan_numeric_codes(source: &str, best_by_code: &mut HashMap<String, ExtractedCode>) {
    for m in NUMERIC_CODE_RE.find_iter(source) {
        let raw = m.as_str();
        let start = m.start();
        let end = m.end();

        // Boundary check: never carve a sub-code out of a longer digit/phone/alnum token.
        if !has_clean_boundaries(source, start, end) {
            continue;
        }

        // Reject currency amounts, percentages, phone numbers, and 4-digit years.
        if is_currency_or_percent(source, start, end)
            || is_phone_context(source, start, end, raw)
            || is_four_digit_year(raw)
        {
            continue;
        }

        let normalized: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
        if !(4..=8).contains(&normalized.len()) || normalized.chars().all(|c| c == '0') {
            continue;
        }

        let mut score: i32 = match normalized.len() {
            6 => 45,
            8 => 40,
            4 | 5 | 7 => 30,
            _ => 20,
        };
        if raw.contains('-') || raw.contains(' ') {
            score += 10;
        }

        let (boost, context) = keyword_boost_and_context(source, start, end);
        score += boost;

        record_candidate(best_by_code, normalized, score, context);
    }
}

fn scan_alnum_codes(source: &str, best_by_code: &mut HashMap<String, ExtractedCode>) {
    for m in ALNUM_CODE_RE.find_iter(source) {
        let raw = m.as_str();
        let start = m.start();
        let end = m.end();

        if !has_clean_boundaries(source, start, end) {
            continue;
        }

        // Reject currency amounts, hex colors, or tokens embedded inside URLs.
        if (start > 0 && matches!(source.as_bytes()[start - 1], b'#' | b'$')) || is_inside_url(source, start) {
            continue;
        }
        if is_currency_or_percent(source, start, end) {
            continue;
        }

        let normalized: String = raw.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        if !(5..=8).contains(&normalized.len()) {
            continue;
        }
        // Require at least one uppercase ASCII letter AND at least one ASCII digit
        // so ordinary words or plain numbers are excluded.
        let has_upper = normalized.bytes().any(|b| b.is_ascii_uppercase());
        let has_digit = normalized.bytes().any(|b| b.is_ascii_digit());
        if !has_upper || !has_digit {
            continue;
        }
        if BOILERPLATE_ALNUM.contains(&normalized.as_str()) {
            continue;
        }

        let mut score: i32 = if normalized.len() >= 6 { 40 } else { 32 };
        if raw.contains('-') {
            score += 8;
        }

        let (boost, context) = keyword_boost_and_context(source, start, end);
        score += boost;

        record_candidate(best_by_code, normalized, score, context);
    }
}

fn record_candidate(best_by_code: &mut HashMap<String, ExtractedCode>, code: String, score: i32, context: String) {
    best_by_code
        .entry(code.clone())
        .and_modify(|existing| {
            if score > existing.score {
                existing.score = score;
                existing.context = context.clone();
            }
        })
        .or_insert(ExtractedCode { code, score, context });
}

/// Checks that the byte slice `start..end` is not part of a larger ASCII
/// alphanumeric, digit-separator, or URL token.
fn has_clean_boundaries(source: &str, start: usize, end: usize) -> bool {
    let bytes = source.as_bytes();

    if start > 0 {
        let prev = bytes[start - 1];
        if prev.is_ascii_alphanumeric() || matches!(prev, b'+' | b'_' | b'@') {
            return false;
        }
        // Reject when preceded by `-` + digit (e.g., `12-3456` or `2026-1234`).
        if prev == b'-' && start >= 2 && bytes[start - 2].is_ascii_digit() {
            return false;
        }
        // Reject when preceded by `.` + digit (e.g., decimals or version numbers).
        if prev == b'.' && start >= 2 && bytes[start - 2].is_ascii_digit() {
            return false;
        }
    }

    if end < bytes.len() {
        let next = bytes[end];
        if next.is_ascii_alphanumeric() || matches!(next, b'@' | b'_') {
            return false;
        }
        // Reject when followed by `-` + digit (e.g., `123-456-7890` phone numbers or `2026-12-15`).
        if next == b'-' && end + 1 < bytes.len() && bytes[end + 1].is_ascii_digit() {
            return false;
        }
        // Reject when followed by ` ` + 4+ digits (e.g., `123 456 7890` phone numbers).
        if next == b' ' {
            let rest = &source[end + 1..];
            let next_digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
            let after_digits = rest.as_bytes().get(next_digits).copied();
            if next_digits >= 3 && after_digits.is_none_or(|b| !b.is_ascii_alphanumeric()) {
                return false;
            }
        }
        // Reject when followed by `%` (percentages).
        if next == b'%' {
            return false;
        }
    }

    true
}

/// Returns true when byte offset `pos` sits inside an `http://` or `https://` URL
/// (that is, after `://` with no intervening whitespace or angle/quote delimiter).
fn is_inside_url(source: &str, pos: usize) -> bool {
    let line_start = source[..pos].rfind('\n').map_or(0, |idx| idx + 1);
    let prefix = &source[line_start..pos];
    let Some(scheme_end) = prefix.rfind("://") else {
        return false;
    };
    let before_scheme = &prefix[..scheme_end];
    let has_http_scheme =
        before_scheme.to_ascii_lowercase().ends_with("http") || before_scheme.to_ascii_lowercase().ends_with("https");
    if !has_http_scheme {
        return false;
    }
    let after_scheme = &prefix[scheme_end + 3..];
    !after_scheme
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | ')' | ']'))
}

fn is_four_digit_year(raw: &str) -> bool {
    if raw.len() != 4 || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    matches!(raw.parse::<u16>(), Ok(1900..=2099))
}

fn is_currency_or_percent(source: &str, start: usize, end: usize) -> bool {
    let before = &source[..start];
    let trimmed_before = before.trim_end();
    if trimmed_before.ends_with(['$', '€', '£', '¥']) {
        return true;
    }
    let lower_before = trimmed_before.to_ascii_lowercase();
    if lower_before.ends_with("usd")
        || lower_before.ends_with("eur")
        || lower_before.ends_with("gbp")
        || lower_before.ends_with("price:")
        || lower_before.ends_with("total:")
    {
        return true;
    }
    let after = source[end..].trim_start();
    let lower_after = after.to_ascii_lowercase();
    lower_after.starts_with("usd")
        || lower_after.starts_with("eur")
        || lower_after.starts_with("gbp")
        || lower_after.starts_with('%')
}

fn is_phone_context(source: &str, start: usize, end: usize, raw: &str) -> bool {
    let before = source[..start].trim_end();
    let lower_before = before.to_ascii_lowercase();
    if lower_before.ends_with("tel:")
        || lower_before.ends_with("phone:")
        || lower_before.ends_with("call ")
        || lower_before.ends_with("call:")
        || lower_before.ends_with("fax:")
        || before.ends_with('+')
    {
        return true;
    }
    // Patterns like `(555) 123-4567` have `(` before or `)` shortly before.
    if raw.contains('-') && before.ends_with(") ") {
        return true;
    }
    let after = source[end..].trim_start();
    after.starts_with("ext.")
}

/// Returns `(score_boost, context_snippet)` based on proximity to verification
/// keywords within a ~100-byte window around the match.
fn keyword_boost_and_context(source: &str, start: usize, end: usize) -> (i32, String) {
    let window_start = floor_char_boundary(source, start.saturating_sub(100));
    let window_end = ceil_char_boundary(source, (end + 100).min(source.len()));
    let window = &source[window_start..window_end];

    // Stop window at blank-line boundaries when possible so unrelated footer text
    // doesn't bleed into the context snippet.
    let context = collapse_whitespace(window.trim());
    let lower = window.to_ascii_lowercase();

    let near_start = floor_char_boundary(source, start.saturating_sub(40));
    let near_end = ceil_char_boundary(source, (end + 40).min(source.len()));
    let near_lower = source[near_start..near_end].to_ascii_lowercase();

    let mut near_hits = 0_i32;
    let mut far_hits = 0_i32;
    let mut seen: HashSet<&str> = HashSet::new();

    for &kw in CODE_KEYWORDS {
        if near_lower.contains(kw) {
            near_hits += 1;
            seen.insert(kw);
        } else if lower.contains(kw) {
            far_hits += 1;
            seen.insert(kw);
        }
    }

    let mut boost = 0;
    if near_hits > 0 {
        boost += 55 + (near_hits - 1).min(3) * 10;
    } else if far_hits > 0 {
        boost += 25 + (far_hits - 1).min(2) * 5;
    }

    // Penalize matches inside URLs so query IDs/order numbers don't outrank body OTPs.
    if context.contains("http://") || context.contains("https://") {
        let on_url_line = window
            .lines()
            .find(|line| line.contains(&source[start..end]))
            .is_some_and(|line| line.contains("http://") || line.contains("https://"));
        if on_url_line {
            boost -= 25;
        }
    }

    (boost, context)
}

fn consider_link(raw_url: &str, label: &str, from_anchor: bool, best_by_url: &mut HashMap<String, ExtractedLink>) {
    let trimmed = trim_url_trailing_punctuation(raw_url.trim());
    let Ok(parsed) = Url::parse(trimmed) else {
        return;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return;
    }

    let normalized_url = parsed.to_string();
    let haystack = format!("{} {}", normalized_url.to_ascii_lowercase(), label.to_ascii_lowercase());

    let kind = classify_link(&haystack);
    let mut score = kind.rank();
    if parsed.scheme() == "https" {
        score += 5;
    }
    if from_anchor && !label.is_empty() {
        score += 5;
    }

    let candidate = ExtractedLink {
        url: normalized_url.clone(),
        kind: kind.as_str().to_owned(),
        label: label.to_owned(),
        score,
    };

    best_by_url
        .entry(normalized_url)
        .and_modify(|existing| {
            if candidate.score > existing.score || (existing.label.is_empty() && !candidate.label.is_empty()) {
                *existing = candidate.clone();
            }
        })
        .or_insert(candidate);
}

fn classify_link(haystack: &str) -> LinkKind {
    const UNSUBSCRIBE_TERMS: &[&str] = &[
        "unsubscribe",
        "optout",
        "opt-out",
        "opt_out",
        "email-preferences",
        "notification-preferences",
    ];
    const RESET_TERMS: &[&str] = &["reset", "password", "passwd", "forgot", "recover"];
    const VERIFICATION_TERMS: &[&str] = &[
        "verify",
        "verification",
        "confirm",
        "activate",
        "validate",
        "magic",
        "callback",
        "auth",
        "signin",
        "sign-in",
        "login",
        "log-in",
        "one-time",
        "otp",
    ];

    if UNSUBSCRIBE_TERMS.iter().any(|term| haystack.contains(term)) {
        return LinkKind::Unsubscribe;
    }
    if RESET_TERMS.iter().any(|term| haystack.contains(term)) {
        return LinkKind::Reset;
    }
    if VERIFICATION_TERMS.iter().any(|term| haystack.contains(term)) {
        return LinkKind::Verification;
    }
    LinkKind::Other
}

fn kind_rank(kind: &str) -> i32 {
    match kind {
        "verification" => LinkKind::Verification.rank(),
        "reset" => LinkKind::Reset.rank(),
        "unsubscribe" => LinkKind::Unsubscribe.rank(),
        _ => LinkKind::Other.rank(),
    }
}

fn trim_url_trailing_punctuation(url: &str) -> &str {
    url.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '>', '"', '\''])
}

fn clean_label(raw: &str) -> String {
    collapse_whitespace(raw.trim())
}

fn collapse_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn decode_basic_html_entities(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn ceil_char_boundary(s: &str, mut idx: usize) -> usize {
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}
