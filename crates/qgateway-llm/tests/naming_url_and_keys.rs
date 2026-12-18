//! Unit tests for Endpoint naming, Model/Level parsing, C9 URL policy, and
//! LLM Key generation, constant-time verification, expiry, disable, and allowlist.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use laravel::http::{HeaderMap, HeaderValue, header};
use qgateway_llm::keys::{
    check_key_status, extract_key_from_headers, generate_key, hash_key, is_model_allowed, verify_key_hash,
};
use qgateway_llm::{
    EndpointScope, KNOWN_LEVELS, KeyAuthError, NamingError, RESERVED_WORDS, UrlPolicyError, is_global_ip,
    is_known_level, resolve_model_name, seed_levels, split_endpoint_and_model, validate_endpoint_name,
    validate_endpoint_url, validate_url_syntax,
};

#[test]
fn endpoint_name_validation_and_reserved_words() {
    for valid in ["openai", "ollama", "my-llm_2", "a", "0x1"] {
        assert!(validate_endpoint_name(valid).is_ok(), "`{valid}` should be valid");
    }

    for &reserved in RESERVED_WORDS {
        assert_eq!(
            validate_endpoint_name(reserved),
            Err(NamingError::ReservedEndpointName(reserved.to_owned())),
            "reserved word `{reserved}` must be rejected"
        );
    }

    for invalid in ["", "OpenAI", "-bad", "_bad", "has space", "a/b", "foo.bar"] {
        assert!(
            validate_endpoint_name(invalid).is_err(),
            "`{invalid}` should be rejected"
        );
    }
}

#[test]
fn model_and_level_resolution_follows_design_rules() {
    // `ollama/llama3:8b`: `8b` is NOT a known Level -> stays part of Model verbatim.
    let resolved = resolve_model_name("ollama/llama3:8b", &[]).unwrap();
    assert_eq!(resolved.endpoint_name, "ollama");
    assert_eq!(resolved.model_id, "llama3:8b");
    assert_eq!(resolved.level, None);
    assert_eq!(resolved.bare_model(), "ollama/llama3:8b");

    // `openai/gpt-5:high` with declared `["high"]` -> Level `Some("high")`.
    let resolved = resolve_model_name("openai/gpt-5:high", &["high".into()]).unwrap();
    assert_eq!(resolved.endpoint_name, "openai");
    assert_eq!(resolved.model_id, "gpt-5");
    assert_eq!(resolved.level.as_deref(), Some("high"));
    assert_eq!(resolved.bare_model(), "openai/gpt-5");

    // Known Level NOT declared on the Model -> 400 UnsupportedLevel naming model and level.
    let err = resolve_model_name("openai/gpt-5:max", &["low".into(), "high".into()]).unwrap_err();
    assert_eq!(
        err,
        NamingError::UnsupportedLevel {
            model: "openai/gpt-5".to_owned(),
            level: "max".to_owned(),
        }
    );

    // Model ids containing slashes (e.g. OpenRouter style) split on FIRST `/` only.
    let parsed = split_endpoint_and_model("openrouter/meta-llama/llama-3.3:free").unwrap();
    assert_eq!(parsed.endpoint_name, "openrouter");
    assert_eq!(parsed.model_part, "meta-llama/llama-3.3:free");

    // All seven known Level words recognized.
    for lvl in KNOWN_LEVELS {
        assert!(is_known_level(lvl));
    }

    // Seed table returns known levels for known providers and empty for unknown.
    assert!(!seed_levels("openai", "gpt-5").is_empty());
    assert!(!seed_levels("anthropic", "claude-opus-4-6").is_empty());
    assert!(seed_levels("ollama", "llama3:8b").is_empty());
}

#[test]
fn c9_url_policy_blocks_non_global_targets_for_programs() {
    // Program-registered Endpoints: https only, no userinfo, no local/private/metadata hosts.
    assert!(validate_url_syntax("https://api.openai.com/v1", EndpointScope::Program).is_ok());
    assert!(validate_url_syntax("https://1.1.1.1/v1", EndpointScope::Program).is_ok());

    assert!(matches!(
        validate_url_syntax("http://api.openai.com/v1", EndpointScope::Program),
        Err(UrlPolicyError::DisallowedScheme { .. })
    ));
    assert!(matches!(
        validate_url_syntax("ftp://api.openai.com/v1", EndpointScope::Program),
        Err(UrlPolicyError::DisallowedScheme { .. })
    ));
    assert_eq!(
        validate_url_syntax("https://user:pass@api.openai.com/v1", EndpointScope::Program),
        Err(UrlPolicyError::UserinfoNotAllowed)
    );

    for forbidden in [
        "https://localhost/v1",
        "https://sub.localhost/v1",
        "https://printer.local/v1",
        "https://metadata.internal/v1",
        "https://metadata.goog/computeMetadata/v1",
        "https://127.0.0.1/v1",
        "https://127.1.2.3/v1",
        "https://10.0.0.1/v1",
        "https://172.16.5.4/v1",
        "https://192.168.1.10/v1",
        "https://169.254.169.254/latest/meta-data",
        "https://100.64.0.1/v1",
        "https://0.0.0.0/v1",
        "https://[::1]/v1",
        "https://[::ffff:127.0.0.1]/v1",
        "https://[::ffff:169.254.169.254]/v1",
        "https://[fe80::1]/v1",
        "https://[fc00::1]/v1",
        "https://[fd00:ec2::254]/latest/meta-data",
    ] {
        assert!(
            validate_url_syntax(forbidden, EndpointScope::Program).is_err(),
            "Program URL `{forbidden}` must be rejected by C9"
        );
    }

    // Owner Endpoints: http and https allowed (e.g. local Ollama), still no userinfo or non-http scheme.
    assert!(validate_url_syntax("http://127.0.0.1:11434/v1", EndpointScope::Owner).is_ok());
    assert!(validate_url_syntax("https://api.anthropic.com", EndpointScope::Owner).is_ok());
    assert_eq!(
        validate_url_syntax("http://user:pass@127.0.0.1:11434/v1", EndpointScope::Owner),
        Err(UrlPolicyError::UserinfoNotAllowed)
    );
    assert!(matches!(
        validate_url_syntax("file:///etc/passwd", EndpointScope::Owner),
        Err(UrlPolicyError::DisallowedScheme { .. })
    ));

    // Direct `is_global_ip` checks.
    assert!(is_global_ip(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))));
    assert!(!is_global_ip(IpAddr::V4(Ipv4Addr::new(100, 64, 1, 1))));
    assert!(!is_global_ip(IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))));
    assert!(is_global_ip(IpAddr::V6(Ipv6Addr::new(
        0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111
    ))));
    assert!(!is_global_ip(IpAddr::V6(Ipv6Addr::new(
        0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254
    ))));
}

#[tokio::test]
async fn c9_url_policy_blocks_dns_resolving_to_loopback() {
    let err = validate_endpoint_url("https://localhost/v1", EndpointScope::Program)
        .await
        .unwrap_err();
    assert!(matches!(err, UrlPolicyError::ForbiddenHost(_)));
}

#[test]
fn llm_key_generation_hashing_verification_and_headers() {
    let key = generate_key();
    assert!(key.plaintext.starts_with("qgk_"));
    assert_eq!(key.plaintext.len(), 4 + 32);
    assert!(key.plaintext[4..].chars().all(|c| c.is_ascii_alphanumeric()));
    assert_eq!(key.display_prefix, key.plaintext[..8]);
    assert_eq!(key.key_hash.len(), 64);
    assert_eq!(key.key_hash, hash_key(&key.plaintext));

    // Debug output must redact plaintext and hash.
    let debug = format!("{key:?}");
    assert!(!debug.contains(&key.plaintext));
    assert!(!debug.contains(&key.key_hash));

    // Constant-time verification.
    assert!(verify_key_hash(&key.plaintext, &key.key_hash));
    assert!(!verify_key_hash("qgk_wrongkey000000000000000000000000", &key.key_hash));
    assert!(!verify_key_hash(&key.plaintext, "short"));

    // Status checks: valid, missing, invalid, disabled, expired.
    assert_eq!(
        check_key_status(Some(&key.plaintext), &key.key_hash, false, None, 1000),
        Ok(())
    );
    assert_eq!(
        check_key_status(None, &key.key_hash, false, None, 1000),
        Err(KeyAuthError::Missing)
    );
    assert_eq!(
        check_key_status(Some("qgk_bad"), &key.key_hash, false, None, 1000),
        Err(KeyAuthError::Invalid)
    );
    assert_eq!(
        check_key_status(Some(&key.plaintext), &key.key_hash, true, None, 1000),
        Err(KeyAuthError::Disabled)
    );
    assert_eq!(
        check_key_status(Some(&key.plaintext), &key.key_hash, false, Some(1000), 1000),
        Err(KeyAuthError::Expired)
    );
    assert_eq!(
        check_key_status(Some(&key.plaintext), &key.key_hash, false, Some(1001), 1000),
        Ok(())
    );

    // Allowlist checks.
    let allowlist = vec!["openai/gpt-5".to_owned()];
    assert!(is_model_allowed(None, "openai/gpt-5"));
    assert!(is_model_allowed(Some(&allowlist), "openai/gpt-5"));
    assert!(!is_model_allowed(Some(&allowlist), "anthropic/claude"));

    // Header extraction: Bearer and x-api-key.
    let mut headers = HeaderMap::new();
    assert_eq!(extract_key_from_headers(&headers), None);

    headers.insert(
        header::AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {}", key.plaintext)).unwrap(),
    );
    assert_eq!(
        extract_key_from_headers(&headers).as_deref(),
        Some(key.plaintext.as_str())
    );

    let mut x_headers = HeaderMap::new();
    x_headers.insert("x-api-key", HeaderValue::from_str(&key.plaintext).unwrap());
    assert_eq!(
        extract_key_from_headers(&x_headers).as_deref(),
        Some(key.plaintext.as_str())
    );
}
