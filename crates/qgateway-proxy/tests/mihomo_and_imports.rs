//! Offline tests for C5 loopback invariants, C12 path confinement, SHA-256
//! NIST vectors, pinned mihomo release manifest, all Proxy importers, Psiphon,
//! and WARP identity persistence.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use qgateway_proxy::{
    CheckTarget, ChildSpec, LiveWarpRegistrar, MIHOMO_VERSION, MihomoConfig, MihomoOutbound, OpenVpnCredentials,
    ProxyKind, RestartPolicy, SecretStore, TcpCheckProber, WarpFuture, WarpIdentity, WarpRegistrar, WarpStore,
    allocate_listen_port, build_psiphon_args, check_chain_cycle, confine_config_path, current_platform_key,
    digests_equal, generate_controller_secret, is_listener_port, is_managed_port, parse_openvpn, parse_proxy_url,
    parse_share_link, parse_subscription_links, parse_wireguard_conf, pinned_download_url, pinned_mihomo_releases,
    pinned_release_for_platform, proxy_secret_key, public_test_placeholder_config, sha256, sha256_hex,
    uses_public_placeholders, validate_psiphon_config, validate_two_hop_chain, verify_sha256_file, write_config,
    write_psiphon_config, yaml_quote,
};

const SAMPLE_CA: &str = "-----BEGIN CERTIFICATE-----\nMIIBCAKEAAE=\n-----END CERTIFICATE-----";
const SAMPLE_CERT: &str = "-----BEGIN CERTIFICATE-----\nMIIBCLIENTAAE=\n-----END CERTIFICATE-----";
const SAMPLE_KEY: &str = "-----BEGIN PRIVATE KEY-----\nMIIBPRIVATEKEYAAE=\n-----END PRIVATE KEY-----";
const SAMPLE_TLS_CRYPT: &str =
    "-----BEGIN OpenVPN Static key V1-----\n0123456789abcdef\n-----END OpenVPN Static key V1-----";

#[test]
fn c5_mihomo_config_enforces_loopback_only_binds_and_managed_ports() {
    let secret = generate_controller_secret().expect("random controller secret");
    assert!(secret.len() >= 32);

    let mut cfg = MihomoConfig::new(&secret).expect("valid config");
    assert_eq!(cfg.external_controller, "127.0.0.1:41999");
    assert!(is_managed_port(41999));
    assert!(!is_listener_port(41999));
    assert!(is_listener_port(42000));
    assert!(is_listener_port(49999));
    assert!(!is_listener_port(40999));
    assert!(!is_listener_port(50000));

    let parsed = parse_share_link(
        "ss-jp",
        "ss://YWVzLTI1Ni1nY206Y2FuYXJ5LXNlY3JldA@198.51.100.10:8388#jp-1",
    )
    .expect("parse ss");
    cfg.upsert_outbound(parsed.outbound).expect("upsert");
    cfg.add_listener("ss-jp", 42000, "ss-jp").expect("listener");

    let yaml = cfg.to_yaml().expect("render yaml");
    assert!(yaml.contains("allow-lan: false"), "{yaml}");
    assert!(yaml.contains("bind-address: \"127.0.0.1\""), "{yaml}");
    assert!(yaml.contains("external-controller: \"127.0.0.1:41999\""), "{yaml}");
    assert!(yaml.contains("skip-cert-verify: false"), "{yaml}");
    assert!(yaml.contains("listen: \"127.0.0.1\""), "{yaml}");
    assert!(yaml.contains("port: 42000"), "{yaml}");
    assert!(!yaml.contains("0.0.0.0"), "wildcard bind leaked: {yaml}");
    assert!(!yaml.contains("::"), "IPv6 wildcard bind leaked: {yaml}");
    assert!(!yaml.contains("tun:"), "tun section must never emit: {yaml}");

    // Refuse out-of-range listener port.
    assert!(cfg.add_listener("bad-port", 1080, "ss-jp").is_err());
    assert!(cfg.add_listener("bad-port-hi", 50000, "ss-jp").is_err());

    // Refuse mutated allow-lan or skip-cert-verify or non-loopback bind.
    let mut tampered = cfg.clone();
    tampered.allow_lan = true;
    assert!(tampered.validate().is_err());

    let mut tampered_bind = cfg.clone();
    tampered_bind.bind_address = "0.0.0.0".to_owned();
    assert!(tampered_bind.validate().is_err());

    let mut tampered_ctrl = cfg.clone();
    tampered_ctrl.external_controller = "0.0.0.0:41999".to_owned();
    assert!(tampered_ctrl.validate().is_err());

    // ChildSpec refuses wildcard binds as well.
    assert!(ChildSpec::new("mihomo", "/bin/mihomo", vec!["--bind".into(), "0.0.0.0".into()]).is_err());
    assert!(ChildSpec::new("mihomo", "/bin/mihomo", vec!["--allow-lan".into()]).is_err());
}

#[test]
fn c12_config_path_confinement_and_pinned_release_checksums() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();

    // Refused traversal, separators, absolute paths, drive letters, reserved names.
    for bad in [
        "",
        ".",
        "..",
        "../escape.yaml",
        "..\\escape.yaml",
        "nested/mihomo.yaml",
        "nested\\mihomo.yaml",
        "/etc/passwd",
        "C:\\evil.yaml",
        "bad\0name.yaml",
        "CON",
        "NUL.txt",
        "trailing.",
        "space ",
    ] {
        assert!(
            confine_config_path(base, bad).is_err(),
            "expected `{bad}` to be refused by C12 confinement"
        );
    }

    let written = write_config(base, "mihomo.yaml", "allow-lan: false\n").expect("write confined");
    assert!(written.starts_with(base));
    assert_eq!(std::fs::read_to_string(&written).unwrap(), "allow-lan: false\n");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let dir_mode = std::fs::metadata(base).unwrap().permissions().mode() & 0o777;
        let file_mode = std::fs::metadata(&written).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);
    }

    // SHA-256 NIST vectors + file verification.
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let expected = sha256_hex(b"qgateway-pinned-archive");
    let archive_path = base.join("mihomo.zip");
    std::fs::write(&archive_path, b"qgateway-pinned-archive").unwrap();
    verify_sha256_file(&archive_path, &expected).expect("checksum matches");
    assert!(verify_sha256_file(&archive_path, &"0".repeat(64)).is_err());
    assert!(verify_sha256_file(&archive_path, "not-hex").is_err());
    assert!(digests_equal(&sha256(b"abc"), &sha256(b"abc")));

    // Pinned mihomo release manifest.
    let releases = pinned_mihomo_releases();
    assert!(!releases.is_empty());
    for rel in releases {
        assert_eq!(rel.version, MIHOMO_VERSION);
        assert!(!rel.url.contains("latest"));
        assert_eq!(rel.sha256.len(), 64);
        assert!(rel.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
    }
    if current_platform_key() != "unsupported" {
        assert!(pinned_release_for_platform(current_platform_key()).is_some());
    }
    assert!(pinned_download_url("latest", "mihomo.zip").is_err());
    assert!(pinned_download_url("v1.19.25", "../evil.zip").is_err());
    assert!(pinned_download_url("v1.19.25", "mihomo-linux-amd64-v1.19.25.gz").is_ok());

    // YAML quoting neutralizes newline injection.
    let quoted = yaml_quote("pass\nallow-lan: true");
    assert!(!quoted.contains('\n'));
    assert!(quoted.contains("\\n"));
}

#[test]
fn share_link_and_proxy_url_importers_parse_and_diagnose_errors() {
    // 1. SIP002 Shadowsocks (base64 userinfo)
    let sip002_b64 = format!(
        "ss://{}@198.51.100.1:8388#tokyo-ss",
        URL_SAFE_NO_PAD.encode("aes-256-gcm:ss-canary-pass")
    );
    let ss = parse_share_link("ss-tokyo", &sip002_b64).expect("SIP002 base64 ss");
    assert_eq!(ss.kind, ProxyKind::ShareLink);
    assert_eq!(ss.suggested_name.as_deref(), Some("tokyo-ss"));
    match ss.outbound {
        MihomoOutbound::Shadowsocks {
            server,
            port,
            cipher,
            password,
            ..
        } => {
            assert_eq!(server, "198.51.100.1");
            assert_eq!(port, 8388);
            assert_eq!(cipher, "aes-256-gcm");
            assert_eq!(password, "ss-canary-pass");
        }
        other => panic!("unexpected outbound: {other:?}"),
    }

    // 2. Legacy base64 Shadowsocks
    let legacy = format!(
        "ss://{}#legacy-ss",
        STANDARD.encode("chacha20-ietf-poly1305:legacy-pass@198.51.100.2:443")
    );
    let ss_legacy = parse_share_link("ss-legacy", &legacy).expect("legacy ss");
    assert_eq!(ss_legacy.outbound.name(), "ss-legacy");

    // Refuse Shadowsocks plugin directive (query string before the fragment).
    let with_plugin = format!(
        "ss://{}@198.51.100.1:8388?plugin=obfs-local#tokyo-ss",
        URL_SAFE_NO_PAD.encode("aes-256-gcm:ss-canary-pass")
    );
    let err = parse_share_link("ss-plug", &with_plugin).unwrap_err();
    assert!(err.message.contains("plugin"), "{}", err.message);

    // 3. VMess
    let vmess_json = serde_json::json!({
        "v": "2",
        "ps": "vmess-eu",
        "add": "edge.example.com",
        "port": "443",
        "id": "11111111-2222-3333-4444-555555555555",
        "aid": "0",
        "scy": "auto",
        "net": "ws",
        "host": "cdn.example.com",
        "path": "/ws",
        "tls": "tls",
        "sni": "edge.example.com"
    });
    let vmess_link = format!("vmess://{}", STANDARD.encode(vmess_json.to_string()));
    let vmess = parse_share_link("vmess-eu", &vmess_link).expect("vmess");
    assert_eq!(vmess.suggested_name.as_deref(), Some("vmess-eu"));
    match vmess.outbound {
        MihomoOutbound::Vmess {
            server,
            port,
            uuid,
            tls,
            ..
        } => {
            assert_eq!(server, "edge.example.com");
            assert_eq!(port, 443);
            assert_eq!(uuid, "11111111-2222-3333-4444-555555555555");
            assert!(tls);
        }
        other => panic!("unexpected outbound: {other:?}"),
    }

    // 4. VLESS
    let vless = parse_share_link(
        "vless-us",
        "vless://aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee@v.example.com:443?security=reality&sni=www.example.com&pbk=PUBKEY123&sid=abcd&type=tcp#vless-reality",
    )
    .expect("vless");
    match vless.outbound {
        MihomoOutbound::Vless {
            tls,
            reality_public_key,
            reality_short_id,
            ..
        } => {
            assert!(tls);
            assert_eq!(reality_public_key.as_deref(), Some("PUBKEY123"));
            assert_eq!(reality_short_id.as_deref(), Some("abcd"));
        }
        other => panic!("unexpected outbound: {other:?}"),
    }

    // 5. Trojan (must force skip-cert-verify=false even if link asks allowInsecure=1)
    let trojan = parse_share_link(
        "trojan-de",
        "trojan://trojan-canary-pw@t.example.com:443?sni=t.example.com&allowInsecure=1#de-1",
    )
    .expect("trojan");
    match trojan.outbound {
        MihomoOutbound::Trojan {
            password,
            skip_cert_verify,
            ..
        } => {
            assert_eq!(password, "trojan-canary-pw");
            assert!(!skip_cert_verify);
        }
        other => panic!("unexpected outbound: {other:?}"),
    }

    // 6. Hysteria2 and hy2 alias
    for link in [
        "hysteria2://hy2-canary@h.example.com:8443?sni=h.example.com&obfs=salamander&obfs-password=obfs-pw&insecure=1#hy",
        "hy2://hy2-canary@h.example.com:8443?sni=h.example.com&obfs=salamander&obfs-password=obfs-pw#hy",
    ] {
        let hy = parse_share_link("hy2-eu", link).expect("hysteria2");
        match hy.outbound {
            MihomoOutbound::Hysteria2 {
                password,
                obfs,
                obfs_password,
                skip_cert_verify,
                ..
            } => {
                assert_eq!(password, "hy2-canary");
                assert_eq!(obfs.as_deref(), Some("salamander"));
                assert_eq!(obfs_password.as_deref(), Some("obfs-pw"));
                assert!(!skip_cert_verify);
            }
            other => panic!("unexpected outbound: {other:?}"),
        }
    }

    // 7. Proxy URLs (http, https, socks5, socks5h)
    let (http_out, _) = parse_proxy_url("p-http", "http://alice:p%40ss@127.0.0.1:8080").unwrap();
    assert!(matches!(
        http_out,
        MihomoOutbound::Http {
            tls: false,
            port: 8080,
            ..
        }
    ));
    let (https_out, _) = parse_proxy_url("p-https", "https://alice:secret@proxy.example.com:8443").unwrap();
    assert!(matches!(
        https_out,
        MihomoOutbound::Http {
            tls: true,
            port: 8443,
            ..
        }
    ));
    let (socks_out, _) = parse_proxy_url("p-socks", "socks5h://bob:pw@127.0.0.1:1080").unwrap();
    assert!(matches!(socks_out, MihomoOutbound::Socks5 { port: 1080, .. }));

    // 8. Bad import diagnostics + subscription decoding
    assert!(parse_share_link("bad", "ftp://example.com:21").is_err());
    assert!(parse_share_link("bad", "ss://!!!not-base64!!!@host:8388").is_err());
    assert!(parse_proxy_url("bad", "socks5://host-only").is_err());

    let sub_b64 = STANDARD.encode(format!("{sip002_b64}\n{legacy}\n"));
    let links = parse_subscription_links(&sub_b64).expect("decode subscription");
    assert_eq!(links.len(), 2);
}

#[test]
fn wireguard_and_openvpn_importers_and_two_hop_chain_validation() {
    // WireGuard .conf
    let wg_conf = "[Interface]\n\
         PrivateKey = wg-priv-canary-key=\n\
         Address = 10.66.66.2/32, fd42:42:42::2/128\n\
         DNS = 1.1.1.1, 8.8.8.8\n\
         MTU = 1420\n\n\
         [Peer]\n\
         PublicKey = wg-peer-public-key=\n\
         PresharedKey = wg-psk-key=\n\
         Endpoint = wg.example.com:51820\n\
         AllowedIPs = 0.0.0.0/0, ::/0\n\
         Reserved = 12, 34, 56\n";
    let wg = parse_wireguard_conf("wg-nl", wg_conf).expect("valid wireguard conf");
    match wg {
        MihomoOutbound::WireGuard {
            server,
            port,
            ip,
            ipv6,
            reserved,
            dns,
            mtu,
            ..
        } => {
            assert_eq!(server, "wg.example.com");
            assert_eq!(port, 51820);
            assert_eq!(ip, "10.66.66.2");
            assert_eq!(ipv6.as_deref(), Some("fd42:42:42::2"));
            assert_eq!(reserved, Some([12, 34, 56]));
            assert_eq!(dns, vec!["1.1.1.1", "8.8.8.8"]);
            assert_eq!(mtu, Some(1420));
        }
        other => panic!("unexpected outbound: {other:?}"),
    }

    // wg-quick and WARP write one Address and one DNS line per family.
    let wg_multiline = "[Interface]\n\
         PrivateKey = wg-priv-canary-key=\n\
         Address = 172.16.0.2/32\n\
         Address = 2606:4700:110:80e3:95b7:f6e2:f3ec:d7e3/128\n\
         DNS = 1.1.1.1\n\
         DNS = 1.0.0.1\n\n\
         [Peer]\n\
         PublicKey = wg-peer-public-key=\n\
         Endpoint = engage.cloudflareclient.com:2408\n\
         AllowedIPs = 0.0.0.0/0, ::/0\n\
         Reserved = 177, 143, 5\n";
    let wg_multi = parse_wireguard_conf("wg-warp", wg_multiline).expect("multi-line Address and DNS parse");
    match wg_multi {
        MihomoOutbound::WireGuard { ip, ipv6, dns, .. } => {
            assert_eq!(ip, "172.16.0.2");
            assert_eq!(ipv6.as_deref(), Some("2606:4700:110:80e3:95b7:f6e2:f3ec:d7e3"));
            assert_eq!(dns, vec!["1.1.1.1", "1.0.0.1"]);
        }
        other => panic!("unexpected outbound: {other:?}"),
    }

    // WireGuard refuses PostUp shell hooks and bad AllowedIPs.
    let bad_wg = format!("{wg_conf}PostUp = /bin/sh -c evil\n");
    assert!(parse_wireguard_conf("wg-bad", &bad_wg).is_err());

    // OpenVPN allowlist: valid profile with inline blocks.
    let valid_ovpn = format!(
        "client\n\
         dev tun\n\
         proto tcp-client\n\
         remote vpn.example.com 1194\n\
         resolv-retry infinite\n\
         nobind\n\
         persist-key\n\
         persist-tun\n\
         remote-cert-tls server\n\
         cipher AES-256-GCM\n\
         auth SHA256\n\
         auth-user-pass\n\
         <ca>\n{SAMPLE_CA}\n</ca>\n\
         <cert>\n{SAMPLE_CERT}\n</cert>\n\
         <key>\n{SAMPLE_KEY}\n</key>\n\
         <tls-crypt>\n{SAMPLE_TLS_CRYPT}\n</tls-crypt>\n"
    );
    let ovpn = parse_openvpn(
        "ovpn-ch",
        &valid_ovpn,
        OpenVpnCredentials {
            username: Some("owner-u".to_owned()),
            password: Some("ovpn-canary-pass".to_owned()),
        },
    )
    .expect("valid allowlisted .ovpn");
    match ovpn {
        MihomoOutbound::OpenVpn {
            server,
            port,
            proto,
            tls_crypt,
            cipher,
            auth,
            ..
        } => {
            assert_eq!(server, "vpn.example.com");
            assert_eq!(port, 1194);
            assert_eq!(proto, "tcp");
            assert_eq!(tls_crypt.as_deref(), Some(SAMPLE_TLS_CRYPT));
            assert_eq!(cipher.as_deref(), Some("AES-256-GCM"));
            assert_eq!(auth.as_deref(), Some("SHA256"));
        }
        other => panic!("unexpected outbound: {other:?}"),
    }

    // mihomo's OpenVPN outbound requires tls-crypt; inline tls-auth and a
    // missing tls-crypt are refused, as are unsupported cipher/auth values.
    let no_tls_crypt = format!(
        "client\ndev tun\nproto udp\nremote vpn.example.com 1194\n<ca>\n{SAMPLE_CA}\n</ca>\n<tls-auth>\n{SAMPLE_TLS_CRYPT}\n</tls-auth>\n"
    );
    let err =
        parse_openvpn("ovpn-no-tc", &no_tls_crypt, OpenVpnCredentials::default()).expect_err("tls-auth is refused");
    assert!(err.message.contains("tls-auth"), "{}", err.message);
    let missing = format!("client\ndev tun\nproto udp\nremote vpn.example.com 1194\n<ca>\n{SAMPLE_CA}\n</ca>\n");
    let err = parse_openvpn("ovpn-missing-tc", &missing, OpenVpnCredentials::default())
        .expect_err("missing tls-crypt is refused");
    assert!(err.message.contains("tls-crypt"), "{}", err.message);
    let bad_cipher = valid_ovpn.replace("cipher AES-256-GCM", "cipher AES-128-CBC");
    let err = parse_openvpn("ovpn-bad-cipher", &bad_cipher, OpenVpnCredentials::default())
        .expect_err("unsupported cipher is refused");
    assert!(err.message.contains("AES-128-CBC"), "{}", err.message);
    let bad_auth = valid_ovpn.replace("auth SHA256", "auth SHA1");
    let err = parse_openvpn("ovpn-bad-auth", &bad_auth, OpenVpnCredentials::default())
        .expect_err("unsupported auth is refused");
    assert!(err.message.contains("SHA1"), "{}", err.message);

    // Explicitly refuse every dangerous OpenVPN directive, naming it.
    for directive in [
        "up /etc/evil.sh",
        "down /etc/evil.sh",
        "route-up cmd",
        "route-pre-down cmd",
        "ipchange cmd",
        "script-security 2",
        "plugin /usr/lib/evil.so",
        "management 127.0.0.1 7505",
        "log /tmp/ovpn.log",
        "status /tmp/ovpn.status",
        "ca /etc/openvpn/ca.crt",
        "cert /etc/openvpn/client.crt",
        "key /etc/openvpn/client.key",
        "tls-auth /etc/openvpn/ta.key 1",
        "tls-crypt /etc/openvpn/tc.key",
        "auth-user-pass /etc/openvpn/pass.txt",
    ] {
        let bad = format!("{valid_ovpn}\n{directive}\n");
        let err = parse_openvpn("ovpn-bad", &bad, OpenVpnCredentials::default())
            .expect_err(&format!("expected `{directive}` to be refused"));
        let expected_word = directive.split_whitespace().next().unwrap();
        assert!(
            err.message.contains(expected_word),
            "error `{}` should name refused directive `{expected_word}`",
            err.message
        );
    }

    // 2-hop Chain validator.
    let known = [("entry-jp", true), ("exit-us", true), ("ps-de", false)];
    assert_eq!(
        validate_two_hop_chain(&["entry-jp".into(), "exit-us".into()], &known).unwrap(),
        ("entry-jp".into(), "exit-us".into())
    );
    // Reject empty, 1 hop, >2 hops, self-reference, unknown, Psiphon hop.
    assert!(validate_two_hop_chain(&[], &known).is_err());
    assert!(validate_two_hop_chain(&["entry-jp".into()], &known).is_err());
    assert!(validate_two_hop_chain(&["entry-jp".into(), "exit-us".into(), "entry-jp".into()], &known).is_err());
    assert!(validate_two_hop_chain(&["entry-jp".into(), "entry-jp".into()], &known).is_err());
    assert!(validate_two_hop_chain(&["entry-jp".into(), "missing".into()], &known).is_err());
    assert!(validate_two_hop_chain(&["ps-de".into(), "exit-us".into()], &known).is_err());

    // Cycle detection: entry-jp -> exit-us already exists, adding exit-us -> entry-jp is a cycle.
    let existing = vec![("entry-jp".to_owned(), Some("exit-us".to_owned()))];
    assert!(check_chain_cycle("exit-us", "entry-jp", &existing).is_err());
    assert!(check_chain_cycle("exit-us", "entry-jp", &[]).is_ok());

    // A chain row is stored under its own name with only its ENTRY hop, so the
    // walk sees edges `chain -> entry`. Two chains sharing one entry (a
    // diamond) is not a cycle and must be accepted; a path that returns to
    // its own entry is a cycle.
    let stored = vec![("chain-one".to_owned(), Some("chain-entry".to_owned()))];
    assert!(check_chain_cycle("chain-exit", "chain-entry", &stored).is_ok());
    let looped = vec![
        ("chain-one".to_owned(), Some("chain-entry".to_owned())),
        ("chain-entry".to_owned(), Some("x".to_owned())),
    ];
    assert!(check_chain_cycle("x", "chain-one", &looped).is_err());
    assert!(check_chain_cycle("h", "c", &[("c".to_owned(), Some("h".to_owned()))]).is_err());

    // Port allocation picks lowest unused port in 42000..=49999.
    assert_eq!(allocate_listen_port(&[]).unwrap(), 42000);
    assert_eq!(allocate_listen_port(&[42000, 42001]).unwrap(), 42002);
}

#[tokio::test]
async fn warp_identity_persists_and_never_reregisters_on_reload() {
    struct CountingRegistrar {
        calls: Arc<AtomicUsize>,
    }

    impl WarpRegistrar for CountingRegistrar {
        fn register<'a>(&'a self, _proxy_name: &'a str) -> WarpFuture<'a> {
            Box::pin(async move {
                let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
                let client_id = STANDARD.encode([10_u8, 20, n as u8]);
                Ok(WarpIdentity {
                    device_id: format!("dev-{n}"),
                    token: format!("warp-canary-token-{n}"),
                    private_key: "warp-canary-private-key".to_owned(),
                    public_key: "warp-public-key".to_owned(),
                    peer_public_key: "peer-pub-key".to_owned(),
                    endpoint_v4: "162.159.192.1".to_owned(),
                    endpoint_v6: "2606:4700:d0::a29f:c001".to_owned(),
                    endpoint_port: 2408,
                    client_id,
                    reserved: [10, 20, n as u8],
                    ipv4: "172.16.0.2".to_owned(),
                    ipv6: "2606:4700:110::2".to_owned(),
                    registered_at: "2026-12-15T00:00:00Z".to_owned(),
                })
            })
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let vault = common::TestSecretStore::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let registrar = Arc::new(CountingRegistrar {
        calls: Arc::clone(&calls),
    });

    // First start: registers once and persists under SecretStore.
    let store1 = WarpStore::new(
        Arc::clone(&vault) as Arc<dyn SecretStore>,
        Arc::clone(&registrar) as Arc<dyn WarpRegistrar>,
    );
    let (id1, registered_new) = store1.load_or_register("warp-main", false).await.unwrap();
    assert!(registered_new);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(id1.device_id, "dev-1");

    // Second start (fresh WarpStore simulating Host restart): reloads sealed
    // identity without calling the registrar again!
    let store2 = WarpStore::new(Arc::clone(&vault) as Arc<dyn SecretStore>, registrar);
    let (id2, registered_new2) = store2.load_or_register("warp-main", false).await.unwrap();
    assert!(!registered_new2);
    assert_eq!(calls.load(Ordering::SeqCst), 1, "WARP must never re-register per start");
    assert_eq!(id1, id2);

    let outbound = id2.to_outbound("warp-main", None).expect("warp wireguard outbound");
    assert!(matches!(
        outbound,
        MihomoOutbound::WireGuard {
            reserved: Some([10, 20, 1]),
            port: 2408,
            ..
        }
    ));

    // Config file written strictly inside temp dir with loopback-only bind.
    let cfg = MihomoConfig::new(generate_controller_secret().unwrap()).unwrap();
    let mut cfg_with_warp = cfg;
    cfg_with_warp.upsert_outbound(outbound).unwrap();
    cfg_with_warp.add_listener("warp-main", 42010, "warp-main").unwrap();
    let path = write_config(dir.path(), "warp.yaml", &cfg_with_warp.to_yaml().unwrap()).unwrap();
    assert!(path.starts_with(dir.path()));
    let warp_yaml = std::fs::read_to_string(&path).unwrap();
    assert!(
        warp_yaml.contains("remote-dns-resolve: true"),
        "a WireGuard outbound with DNS must resolve names through the tunnel: {warp_yaml}"
    );
    assert_eq!(proxy_secret_key("warp-main"), "proxy.warp-main");

    // Without an explicit registrar bound, `over_secret_store` refuses to
    // fabricate fake random WARP keys, while `save` persists a pre-registered
    // identity directly and `load` reloads it cleanly.
    let no_reg = WarpStore::over_secret_store(Arc::clone(&vault) as Arc<dyn SecretStore>);
    assert!(!no_reg.has_registrar());
    assert!(no_reg.load_or_register("warp-missing", false).await.is_err());

    let prereg = WarpIdentity {
        device_id: "dev-prereg".to_owned(),
        token: "tok-prereg".to_owned(),
        private_key: "priv-prereg".to_owned(),
        public_key: "pub-prereg".to_owned(),
        peer_public_key: "peer-prereg".to_owned(),
        endpoint_v4: "162.159.192.1".to_owned(),
        endpoint_v6: "2606:4700:d0::a29f:c001".to_owned(),
        endpoint_port: 2408,
        client_id: STANDARD.encode([7_u8, 8, 9]),
        reserved: [7, 8, 9],
        ipv4: "172.16.0.2".to_owned(),
        ipv6: "2606:4700:110::2".to_owned(),
        registered_at: "2026-12-17T00:00:00Z".to_owned(),
    };
    no_reg.save("warp-prereg", &prereg).await.unwrap();
    assert_eq!(no_reg.load("warp-prereg").await.unwrap(), Some(prereg));
}

#[tokio::test]
async fn live_warp_registrar_registers_through_the_api_and_returns_valid_keys() {
    use std::sync::Mutex;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(String::new()));
    let seen_bg = Arc::clone(&seen);
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end;
        loop {
            let n = socket.read(&mut chunk).await.unwrap_or(0);
            if n == 0 {
                return;
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                header_end = pos + 4;
                break;
            }
        }
        let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
        let content_length = head
            .lines()
            .find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or(0);
        while buf.len() < header_end + content_length {
            let n = socket.read(&mut chunk).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        *seen_bg.lock().unwrap() = format!("{head}{}", String::from_utf8_lossy(&buf[header_end..]));
        let body = r#"{"id":"dev-live-1","token":"tok-live-1","config":{"client_id":"BwgJ","peers":[{"public_key":"peer-pub-key","endpoint":{"host":"engage.cloudflareclient.com:2408","v4":"162.159.192.8:0","v6":"2606:4700:d0::a29f:c001","ports":[2408]}}],"interface":{"addresses":{"v4":"172.16.0.2","v6":"2606:4700:110::2"}}}}"#;
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = socket.write_all(reply.as_bytes()).await;
    });

    let registrar = LiveWarpRegistrar::with_base_url(&format!("http://{addr}")).unwrap();
    let env = common::TestEnv::new();
    let app = env.build_app();
    let identity = app
        .scope(async || registrar.register("warp-live").await)
        .await
        .expect("WARP registration succeeds");
    assert_eq!(identity.device_id, "dev-live-1");
    assert_eq!(identity.token, "tok-live-1");
    assert_eq!(identity.endpoint_v4, "162.159.192.8");
    assert_eq!(identity.endpoint_port, 2408);
    assert_eq!(identity.reserved, [7, 8, 9]);
    assert_eq!(identity.client_id, STANDARD.encode([7_u8, 8, 9]));
    assert_eq!(identity.ipv4, "172.16.0.2");
    assert_eq!(identity.peer_public_key, "peer-pub-key");

    // The returned keys are a real X25519 pair.
    let private: [u8; 32] = STANDARD.decode(&identity.private_key).unwrap().try_into().unwrap();
    let derived = x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(private));
    assert_eq!(identity.public_key, STANDARD.encode(derived.as_bytes()));

    let request = seen.lock().unwrap().clone();
    assert!(request.starts_with("POST /reg HTTP/1.1"), "{request}");
    assert!(
        request.to_ascii_lowercase().contains("cf-client-version: a-6.11-2223"),
        "{request}"
    );
    let body_start = request.find("\r\n\r\n").unwrap() + 4;
    let body: serde_json::Value = serde_json::from_str(&request[body_start..]).unwrap();
    assert_eq!(body["key"].as_str(), Some(identity.public_key.as_str()));
    assert_eq!(body["model"].as_str(), Some("PC"));
    assert!(body["tos"].as_str().is_some_and(|tos| !tos.is_empty()));

    assert!(LiveWarpRegistrar::with_base_url("ftp://example.test").is_err());
    assert!(LiveWarpRegistrar::with_base_url("https://user:pass@example.test").is_err());
}

#[test]
fn psiphon_requires_owner_binary_and_config_and_forces_loopback() {
    let dir = tempfile::tempdir().unwrap();
    let placeholder = public_test_placeholder_config("US", 42050);
    assert!(uses_public_placeholders(&placeholder));

    let validated = validate_psiphon_config("/opt/psiphon/psiphon-tunnel-core", &placeholder, "us", 42050)
        .expect("valid psiphon config");
    assert_eq!(validated.region, "US");

    // Refuses missing binary, non-loopback ListenInterface, and unmanaged port.
    assert!(validate_psiphon_config("", &placeholder, "US", 42050).is_err());
    let bad_iface = placeholder.replace("127.0.0.1", "0.0.0.0");
    assert!(validate_psiphon_config("/opt/psiphon/bin", &bad_iface, "US", 42050).is_err());
    assert!(validate_psiphon_config("/opt/psiphon/bin", &placeholder, "US", 1080).is_err());

    let (cfg_path, args) = build_psiphon_args(dir.path(), "ps-us", 42050).expect("psiphon args");
    assert!(cfg_path.starts_with(dir.path()));
    // Flag names match the official ConsoleClient's Go flag parser. The
    // SOCKS port and interface come from the config JSON
    // (`LocalSocksProxyPort`, `ListenInterface`), which
    // `write_psiphon_config` pins to the managed port and `127.0.0.1`;
    // this binary exits quietly when `-listenInterface` is passed, so
    // loopback binding is enforced through the config only.
    assert!(args.windows(2).any(|w| w[0] == "--config"));
    assert!(args.windows(2).any(|w| w[0] == "--serverList"));
    assert!(args.windows(2).any(|w| w[0] == "--dataRootDirectory"));

    let written = write_psiphon_config(dir.path(), "ps-us", &validated).expect("write psiphon conf");
    assert!(written.starts_with(dir.path()));
    let body = std::fs::read_to_string(&written).unwrap();
    let rendered: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(rendered["LocalSocksProxyPort"], 42050);
    assert_eq!(rendered["EgressRegion"], "US");
    assert!(
        rendered.get("ListenInterface").is_none(),
        "the client binds loopback by default; ListenInterface with an IP makes it exit"
    );
    assert!(!body.contains("0.0.0.0"));

    // An Owner-owned server entry cannot carry an EgressRegion: the client
    // refuses that combination.
    let mut owned: serde_json::Value = serde_json::from_str(&placeholder).unwrap();
    owned["TargetServerEntry"] = serde_json::Value::String("302030".into());
    let owned_text = owned.to_string();
    let owned_valid = validate_psiphon_config("/opt/psiphon/bin", &owned_text, "US", 42051).unwrap();
    let owned_path = write_psiphon_config(dir.path(), "ps-own", &owned_valid).unwrap();
    let owned_written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&owned_path).unwrap()).unwrap();
    assert_eq!(owned_written["TargetServerEntry"], "302030");
    assert!(owned_written.get("EgressRegion").is_none(), "{owned_written}");
}

#[laravel::test]
async fn loopback_tcp_check_prober_and_restart_policy_math() {
    let env = common::TestEnv::new();
    let app = env.build_app();
    app.scope(async || {
        // Verify default exponential backoff schedule: 1s, 2s, 4s, 8s, 16s (cap 5).
        let policy = RestartPolicy::default();
        assert_eq!(policy.max_restarts, 5);
        assert_eq!(policy.delay_for(0), Duration::from_secs(1));
        assert_eq!(policy.delay_for(1), Duration::from_secs(2));
        assert_eq!(policy.delay_for(2), Duration::from_secs(4));
        assert_eq!(policy.delay_for(3), Duration::from_secs(8));
        assert_eq!(policy.delay_for(4), Duration::from_secs(16));
        assert_eq!(policy.delay_for(10), Duration::from_secs(16));

        // Real loopback TCP listener check.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let prober = TcpCheckProber::new(Duration::from_secs(2));
        let target = CheckTarget {
            proxy_name: "local-test".to_owned(),
            enabled: true,
            listen_port: port,
        };

        let probe_fut = qgateway_proxy::run_check(&target, &prober);
        let accept_fut = async {
            let _ = listener.accept().await;
        };
        let (res, ()) = tokio::join!(probe_fut, accept_fut);
        let outcome = res.expect("loopback check succeeds");
        assert!(outcome.ok);

        // Real closed loopback port fails cleanly.
        drop(listener);
        let failed = qgateway_proxy::run_check(&target, &prober).await.unwrap();
        assert!(!failed.ok);
        assert!(failed.error.is_some());

        // Disabled proxy refused before probing.
        let mut disabled = target;
        disabled.enabled = false;
        assert!(qgateway_proxy::run_check(&disabled, &prober).await.is_err());
    })
    .await;
}
