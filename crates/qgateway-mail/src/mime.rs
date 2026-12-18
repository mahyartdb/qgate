//! RFC 5322 / MIME Email parsing (`mail-parser` 1.0).
//!
//! Never executes attachment content. Extracts sender, subject, plain text
//! body (with HTML-to-text fallback when only HTML is present), sanitized
//! HTML (C10, only when the message actually carried an HTML part), and
//! attachment summaries (filename, content_type, size).

use mail_parser::MessageParser;
use serde::{Deserialize, Serialize};

use crate::sanitize::sanitize_html;

/// Metadata summary of one attachment on a received Email.
///
/// Attachment payloads are never stored or executed; only the summary is kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentSummary {
    pub filename: String,
    pub content_type: String,
    pub size: usize,
}

/// Parsed Email fields ready for code/link extraction and storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedEmail {
    pub sender: String,
    pub subject: String,
    pub text_body: String,
    pub sanitized_html: Option<String>,
    pub attachments: Vec<AttachmentSummary>,
}

/// Parse raw RFC 5322 / MIME bytes into a [`ParsedEmail`].
///
/// `mail-parser` handles malformed MIME structures without panicking; when
/// input is empty or completely unparseable, returns an error with a clear
/// message.
pub fn parse_email(raw: &[u8]) -> Result<ParsedEmail, &'static str> {
    if raw.is_empty() {
        return Err("email body is empty");
    }

    let Some(message) = MessageParser::default().parse(raw) else {
        return Err("input is not a parseable RFC 5322 email");
    };

    let sender = message
        .from()
        .and_then(|list| list.first())
        .map(|mailbox| match mailbox.address() {
            Some(addr) if !addr.is_empty() => addr.to_owned(),
            _ => mailbox.name().unwrap_or_default().to_owned(),
        })
        .unwrap_or_default();

    let subject = message.subject().unwrap_or_default().to_owned();

    // Collect only actual HTML parts (not text_to_html-synthesized HTML from
    // plain text) so plain-text-only emails have `sanitized_html: None`.
    let raw_html: String = message
        .html_body()
        .filter(|part| matches!(part.kind(), mail_parser::PartKind::Html))
        .filter_map(|part| part.text())
        .collect::<Vec<_>>()
        .join("\n");

    let has_html = !raw_html.trim().is_empty();
    let sanitized_html = has_html.then(|| sanitize_html(&raw_html));

    // Prefer genuine `text/plain` parts; fall back to HTML-to-text when only
    // HTML exists.
    let plain_parts: Vec<String> = message
        .text_body()
        .filter(|part| matches!(part.kind(), mail_parser::PartKind::Text))
        .filter_map(|part| part.text().map(|t| t.into_owned()))
        .collect();

    let text_body = if !plain_parts.is_empty() {
        plain_parts.join("\n")
    } else if has_html {
        mail_parser::html_to_text(&raw_html)
    } else {
        // Malformed/non-MIME plain body fallback.
        String::from_utf8_lossy(raw).into_owned()
    };

    let attachments = message
        .attachments()
        .map(|part| {
            let filename = part
                .attachment_name()
                .filter(|name| !name.is_empty())
                .unwrap_or("unnamed")
                .to_owned();
            let content_type = part
                .content_type()
                .map(|ct| match ct.subtype() {
                    Some(sub) if !sub.is_empty() => format!("{}/{}", ct.ctype(), sub),
                    _ => ct.ctype().to_owned(),
                })
                .unwrap_or_else(|| "application/octet-stream".to_owned());
            let size = part.decoded_len();
            AttachmentSummary {
                filename,
                content_type,
                size,
            }
        })
        .collect();

    Ok(ParsedEmail {
        sender,
        subject,
        text_body,
        sanitized_html,
        attachments,
    })
}
