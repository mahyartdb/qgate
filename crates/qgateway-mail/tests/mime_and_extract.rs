//! Package tests for MIME parsing, C10 HTML sanitization, code extraction,
//! link classification and Mail Worker script generation.

use qgateway_mail::extract::{extract_codes, extract_links};
use qgateway_mail::mime::parse_email;
use qgateway_mail::sanitize::sanitize_html;
use qgateway_mail::worker_script::{MAX_MESSAGE_BYTES, SECRET_HEADER, generate_worker_script};

#[test]
fn mime_parses_plain_text_email() {
    let raw = concat!(
        "From: Alice Example <alice@example.com>\r\n",
        "To: signup@mydomain.test\r\n",
        "Subject: Your login code\r\n",
        "Content-Type: text/plain; charset=utf-8\r\n",
        "\r\n",
        "Your verification code is 482910.\r\n"
    );

    let parsed = parse_email(raw.as_bytes()).expect("plain email parses");
    assert_eq!(parsed.sender, "alice@example.com");
    assert_eq!(parsed.subject, "Your login code");
    assert!(parsed.text_body.contains("482910"));
    assert_eq!(parsed.sanitized_html, None);
    assert!(parsed.attachments.is_empty());
}

#[test]
fn mime_parses_multipart_text_html_and_attachments() {
    let raw = concat!(
        "From: Security <security@service.example>\r\n",
        "To: user@mydomain.test\r\n",
        "Subject: Confirm your account\r\n",
        "MIME-Version: 1.0\r\n",
        "Content-Type: multipart/mixed; boundary=\"outer\"\r\n",
        "\r\n",
        "--outer\r\n",
        "Content-Type: multipart/alternative; boundary=\"alt\"\r\n",
        "\r\n",
        "--alt\r\n",
        "Content-Type: text/plain; charset=utf-8\r\n",
        "\r\n",
        "Plain code: 918273\r\n",
        "--alt\r\n",
        "Content-Type: text/html; charset=utf-8\r\n",
        "\r\n",
        "<html><body><p>HTML code: <b>918273</b></p>",
        "<script>alert(1)</script>",
        "<img src=\"https://tracker.evil/pixel.png\">",
        "<a href=\"https://service.example/verify?t=abc\">Verify</a>",
        "</body></html>\r\n",
        "--alt--\r\n",
        "--outer\r\n",
        "Content-Type: application/pdf; name=\"invoice.pdf\"\r\n",
        "Content-Disposition: attachment; filename=\"invoice.pdf\"\r\n",
        "Content-Transfer-Encoding: base64\r\n",
        "\r\n",
        "JVBERi0xLjQK\r\n",
        "--outer--\r\n"
    );

    let parsed = parse_email(raw.as_bytes()).expect("multipart email parses");
    assert_eq!(parsed.sender, "security@service.example");
    assert_eq!(parsed.subject, "Confirm your account");
    assert!(parsed.text_body.contains("Plain code: 918273"));
    assert_eq!(parsed.attachments.len(), 1);
    assert_eq!(parsed.attachments[0].filename, "invoice.pdf");
    assert_eq!(parsed.attachments[0].content_type, "application/pdf");
    assert_eq!(parsed.attachments[0].size, 9); // "%PDF-1.4\n"

    let html = parsed.sanitized_html.expect("HTML part should produce sanitized_html");
    assert!(html.contains("<b>918273</b>"));
    assert!(html.contains("https://service.example/verify?t=abc"));
    assert!(!html.contains("<script"));
    assert!(!html.contains("<img"));
    assert!(!html.contains("tracker.evil"));
}

#[test]
fn mime_handles_html_only_empty_and_malformed_input() {
    assert!(parse_email(b"").is_err());
    assert!(parse_email(b"not an rfc5322 message at all").is_err());

    let html_only = concat!(
        "From: noreply@bank.example\r\n",
        "Subject: OTP\r\n",
        "Content-Type: text/html; charset=utf-8\r\n",
        "\r\n",
        "<div><p>Your OTP is <strong>654321</strong></p></div>\r\n"
    );
    let parsed = parse_email(html_only.as_bytes()).expect("html-only email parses");
    assert!(parsed.text_body.contains("654321"));
    assert!(
        parsed
            .sanitized_html
            .as_deref()
            .is_some_and(|h| h.contains("<strong>654321</strong>"))
    );

    // Malformed MIME boundary / broken transfer encoding must not panic.
    let malformed = concat!(
        "From: broken@example.com\r\n",
        "Subject: Broken\r\n",
        "MIME-Version: 1.0\r\n",
        "Content-Type: multipart/mixed; boundary=\"missing_end\"\r\n",
        "Content-Transfer-Encoding: base64\r\n",
        "\r\n",
        "!!!not-valid-base64!!!\r\n"
    );
    let parsed_malformed = parse_email(malformed.as_bytes()).expect("malformed MIME degrades safely");
    assert_eq!(parsed_malformed.subject, "Broken");
}

#[test]
fn c10_sanitization_strips_scripts_forms_handlers_remote_images_and_css_urls() {
    let hostile_html = r#"
        <style>body { background: url(https://css.evil/bg.png); }</style>
        <script>alert('xss')</script>
        <iframe src="https://evil.example/frame"></iframe>
        <form action="https://evil.example/steal" method="post">
            <input type="text" name="otp" />
            <button type="submit">Submit</button>
            <textarea>secret</textarea>
            <select><option>1</option></select>
        </form>
        <div onclick="alert(1)" onmouseover="steal()" style="background-image: url(https://css.evil/div.png)">
            <p>Hello <b>World</b></p>
            <img src="https://tracker.evil/open.png" srcset="https://tracker.evil/open2x.png 2x" onerror="xss()" />
            <a href="javascript:alert(1)">JS Link</a>
            <a href="  jAvAsCrIpT:alert(2)">Obfuscated JS Link</a>
            <a href="data:text/html,<script>alert(3)</script>">Data Link</a>
            <a href="vbscript:msgbox(1)">VBS Link</a>
            <a href="//protocol-relative.evil/x">Proto Rel</a>
            <a href="https://good.example/confirm">Confirm Account</a>
            <a href="mailto:help@good.example">Support</a>
        </div>
    "#;

    let cleaned = sanitize_html(hostile_html);
    let lower = cleaned.to_ascii_lowercase();

    assert!(cleaned.contains("Hello"));
    assert!(cleaned.contains("<b>World</b>"));
    assert!(cleaned.contains("https://good.example/confirm"));
    assert!(cleaned.contains("mailto:help@good.example"));
    assert!(cleaned.contains("noopener noreferrer"));

    for forbidden in [
        "<script",
        "alert(",
        "<iframe",
        "<form",
        "<input",
        "<button",
        "<textarea",
        "<select",
        "<img",
        "srcset",
        "onclick",
        "onmouseover",
        "onerror",
        "javascript:",
        "vbscript:",
        "data:",
        "style=",
        "url(",
        "tracker.evil",
        "css.evil",
        "evil.example",
        "protocol-relative.evil",
    ] {
        assert!(
            !lower.contains(forbidden),
            "forbidden pattern `{forbidden}` survived sanitization: {cleaned}"
        );
    }
}

#[test]
fn code_extraction_ranks_otp_and_filters_years_prices_and_boilerplate() {
    let body = concat!(
        "Copyright 2026 Example Corp.\n",
        "Your order total is $49.99 (order #123456 on 2026-12-15).\n",
        "Call +1 555-123-4567 or tel: 800-555-0199 for help.\n",
        "Reference URL: https://example.com/orders/2026?id=99887766&ref=ABC123\n",
        "Encoding: UTF8 / BASE64 / RFC5322.\n",
        "Save 25% with price: 1999 USD.\n\n",
        "Your verification code is 739204. It expires in 10 minutes.\n",
        "Backup security token: AB-4821.\n"
    );

    let codes = extract_codes(body, None);
    assert!(!codes.is_empty(), "expected OTP codes to be extracted");

    let top = &codes[0];
    assert_eq!(top.code, "739204");

    let alnum = codes
        .iter()
        .find(|c| c.code == "AB4821")
        .expect("alphanumeric code AB-4821 should be extracted as AB4821");
    assert!(alnum.score > 40);

    let found_strings: Vec<&str> = codes.iter().map(|c| c.code.as_str()).collect();
    for rejected in [
        "2026",
        "4999",
        "1999",
        "5551234567",
        "8005550199",
        "UTF8",
        "BASE64",
        "RFC5322",
        "ABC123",
    ] {
        assert!(
            !found_strings.contains(&rejected),
            "false positive `{rejected}` should be filtered, got: {found_strings:?}"
        );
    }
}

#[test]
fn link_classification_ranks_verification_reset_other_unsubscribe() {
    let html = r#"
        <p>
            <a href="https://app.example/unsubscribe?u=42">Unsubscribe</a>
            <a href="https://app.example/docs/welcome">Read Docs</a>
            <a href="https://app.example/account/password-reset?t=1">Reset Password</a>
            <a href="https://app.example/verify?token=xyz">Verify Email</a>
            <a href="javascript:alert(1)">Ignored</a>
            <a href="mailto:test@example.com">Ignored Mailto</a>
        </p>
    "#;
    let text = "Visit https://app.example/verify?token=xyz or https://app.example/status.";

    let links = extract_links(text, Some(html));
    let kinds: Vec<&str> = links.iter().map(|l| l.kind.as_str()).collect();

    assert_eq!(
        kinds,
        vec!["verification", "reset", "other", "other", "unsubscribe"],
        "unexpected link ordering: {links:?}"
    );
    assert_eq!(links[0].url, "https://app.example/verify?token=xyz");
    assert_eq!(links[0].label, "Verify Email");
    assert_eq!(links[1].url, "https://app.example/account/password-reset?t=1");
    assert_eq!(links.last().unwrap().url, "https://app.example/unsubscribe?u=42");
}

#[test]
fn worker_script_contains_guard_rails_and_no_secrets() {
    let script = generate_worker_script("Example.COM", None);

    assert!(script.contains("export default"));
    assert!(script.contains("async email(message, env, ctx)"));
    assert!(script.contains(SECRET_HEADER));
    assert!(
        !script.contains("providedSecret") && !script.contains("message.headers.get"),
        "an inbound email never carries the worker secret; only Qgateway checks it on ingest"
    );
    assert!(script.contains("env.QGATEWAY_MAIL_SECRET"));
    assert!(script.contains(&MAX_MESSAGE_BYTES.to_string()));
    assert!(script.contains("const EXPECTED_DOMAIN = \"example.com\";"));
    assert!(!script.contains("qgm_"));
}
