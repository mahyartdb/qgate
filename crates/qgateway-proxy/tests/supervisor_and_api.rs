//! Package integration tests against a real temporary SQLite database:
//! - Migrations (`proxies`, `proxy_subscriptions`, `proxy_checks`)
//! - Supervisor crash-restart with exponential backoff + cap -> Unready,
//!   survives caller task drop, clean `stop` / `stop_all`
//! - Full `/api/proxy/*` HTTP lifecycle (import, list, enable, disable, check,
//!   delete, subscriptions CRUD, mihomo preview)
//! - `resolve_exit_listener` seam
//! - Canary secret-absence test across HTTP responses and SQLite tables

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use laravel::testing::prelude::*;
use qgateway_proxy::{ChildSpec, RestartPolicy, Supervisor, resolve_exit_listener};
use serde_json::json;

/// Cross-platform long-running child command (pings loopback for 30s on Windows,
/// sleeps 30s on Unix).
fn long_running_spec(name: &str) -> ChildSpec {
    #[cfg(windows)]
    let (program, args) = ("ping", vec!["127.0.0.1".to_owned(), "-n".to_owned(), "30".to_owned()]);
    #[cfg(not(windows))]
    let (program, args) = ("sleep", vec!["30".to_owned()]);

    ChildSpec::new(name, program, args).expect("valid long-running spec")
}

/// Cross-platform fast-exiting child command for crash-restart testing.
fn crashing_spec(name: &str) -> ChildSpec {
    #[cfg(windows)]
    let (program, args) = ("cmd", vec!["/C".to_owned(), "exit 1".to_owned()]);
    #[cfg(not(windows))]
    let (program, args) = ("sh", vec!["-c".to_owned(), "exit 1".to_owned()]);

    ChildSpec::new(name, program, args).expect("valid crashing spec")
}

async fn wait_until_deadline(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    predicate()
}

#[laravel::test]
async fn migrations_run_on_temp_sqlite_and_routes_answer() {
    let env = common::TestEnv::new();
    let prober = common::FakeCheckProber::passing(7);
    let app = env.build_app_with_prober(prober);

    app.scope(async || {
        // Run the package's own registered migrations directly against our
        // real temporary SQLite file inside `tempfile::TempDir`.
        app.command("migrate").await.assert_successful();
        assert!(
            env.db_path.exists(),
            "temporary SQLite file must exist on disk after migrate"
        );
        app.assert_database_count("migrations", 3).await;
        app.assert_database_count("proxies", 0).await;
        app.assert_database_count("proxy_subscriptions", 0).await;
        app.assert_database_count("proxy_checks", 0).await;

    // Import a Shadowsocks proxy over HTTP.
    let ss_link = format!(
        "ss://{}@198.51.100.10:8388#jp",
        STANDARD.encode("aes-256-gcm:CANARY_SS_PW_9911")
    );
    app.post("/api/proxy/import")
        .json(json!({
            "name": "ss-jp",
            "kind": "share_link",
            "link": ss_link,
        }))
        .await
        .assert_ok()
        .assert_json(json!({
            "name": "ss-jp",
            "kind": "share_link",
            "enabled": true,
            "ready": false,
            "address": "socks5h://127.0.0.1:42000",
        }));

    // Duplicate name refused with 422.
    app.post("/api/proxy/import")
        .json(json!({
            "name": "ss-jp",
            "kind": "share_link",
            "link": ss_link,
        }))
        .await
        .assert_unprocessable();

    // Bad OpenVPN directive refused with 422 naming the directive.
    let bad_ovpn = app
        .post("/api/proxy/import")
        .json(json!({
            "name": "bad-ovpn",
            "kind": "openvpn",
            "config": "client\nremote vpn.example.com 1194\nscript-security 2\n<ca>\n-----BEGIN CERTIFICATE-----\nX\n-----END CERTIFICATE-----\n</ca>\n",
        }))
        .await;
    bad_ovpn.assert_unprocessable();
    assert!(
        bad_ovpn.text().contains("script-security"),
        "422 diagnostic must name refused directive: {}",
        bad_ovpn.text()
    );

    // Import WireGuard, OpenVPN, Trojan, Psiphon, WARP, and a 2-hop chain.
    app.post("/api/proxy/import")
        .json(json!({
            "name": "wg-de",
            "kind": "wireguard",
            "config": "[Interface]\nPrivateKey = CANARY_WG_PRIV_KEY\nAddress = 10.66.0.2/32\n[Peer]\nPublicKey = wg-peer-pub\nEndpoint = wg.example.com:51820\nAllowedIPs = 0.0.0.0/0\n",
        }))
        .await
        .assert_ok()
        .assert_json_path("address", "socks5h://127.0.0.1:42001");

    app.post("/api/proxy/import")
        .json(json!({
            "name": "ovpn-ch",
            "kind": "openvpn",
            "username": "ovpn-user",
            "password": "CANARY_OVPN_PASS",
            "config": "client\nproto udp\nremote vpn.example.com 1194\n<ca>\n-----BEGIN CERTIFICATE-----\nCA\n-----END CERTIFICATE-----\n</ca>\n<cert>\n-----BEGIN CERTIFICATE-----\nCANARY_OVPN_CERT\n-----END CERTIFICATE-----\n</cert>\n<key>\n-----BEGIN PRIVATE KEY-----\nCANARY_OVPN_KEY\n-----END PRIVATE KEY-----\n</key>\n<tls-crypt>\n-----BEGIN OpenVPN Static key V1-----\n0123456789abcdef\n-----END OpenVPN Static key V1-----\n</tls-crypt>\n",
        }))
        .await
        .assert_ok()
        .assert_json_path("address", "socks5h://127.0.0.1:42002");

    app.post("/api/proxy/import")
        .json(json!({
            "name": "ps-us",
            "kind": "psiphon",
            "binary_path": "/owner/psiphon-tunnel-core",
            "region": "US",
            "config": qgateway_proxy::public_test_placeholder_config("US", 42003),
        }))
        .await
        .assert_ok()
        .assert_json_path("region", "US");

    // WARP import without `warp_identity` is refused (no fake random production keys).
    let refused_warp = app
        .post("/api/proxy/import")
        .json(json!({
            "name": "warp-fake",
            "kind": "warp",
        }))
        .await;
    refused_warp.assert_unprocessable();
    assert!(
        refused_warp.text().contains("warp_identity"),
        "expected 422 explaining pre-registered warp_identity requirement: {}",
        refused_warp.text()
    );
    assert!(!env.vault.raw_snapshot().contains_key("proxy.warp.warp-fake"));

    // Pre-registered WARP identity persists directly via WarpStore with zero network calls.
    let warp_reserved = [11_u8, 22, 33];
    let warp_client_id = STANDARD.encode(warp_reserved);
    app.post("/api/proxy/import")
        .json(json!({
            "name": "warp-near",
            "kind": "warp",
            "warp_identity": {
                "device_id": "dev-prereg-1",
                "token": "CANARY_WARP_TOK_4422",
                "private_key": "CANARY_WARP_PRIV_8811",
                "public_key": "warp-pub-key-1",
                "peer_public_key": qgateway_proxy::WARP_PEER_PUBLIC_KEY,
                "endpoint_v4": "162.159.192.1",
                "endpoint_v6": "2606:4700:d0::a29f:c001",
                "endpoint_port": 2408,
                "client_id": warp_client_id,
                "reserved": warp_reserved,
                "ipv4": "172.16.0.2",
                "ipv6": "2606:4700:110:8a36:df92:102a:9602:fa18",
                "registered_at": "2026-12-17T00:00:00Z"
            }
        }))
        .await
        .assert_ok()
        .assert_json_path("kind", "warp")
        .assert_json_path("region", "nearest");

    app.post("/api/proxy/import")
        .json(json!({
            "name": "chain-2hop",
            "kind": "chain",
            "hops": ["ss-jp", "wg-de"],
        }))
        .await
        .assert_ok()
        .assert_json_path("kind", "chain");

    // Self-referencing chain refused with 422.
    app.post("/api/proxy/import")
        .json(json!({
            "name": "bad-chain",
            "kind": "chain",
            "hops": ["ss-jp", "ss-jp"],
        }))
        .await
        .assert_unprocessable();

    // Check -> Ready, Disable -> Check refused, Enable -> resolve_exit_listener works.
    app.post("/api/proxy/ss-jp/check")
        .await
        .assert_ok()
        .assert_json(json!({
            "name": "ss-jp",
            "ok": true,
            "ready": true,
            "latency_ms": 7,
        }));
    app.assert_database_count("proxy_checks", 1).await;

    app.post("/api/proxy/ss-jp/check")
        .await
        .assert_ok();
    app.assert_database_count("proxy_checks", 2).await;

    // Resolve Exit seam inside app context.
    let resolved = resolve_exit_listener("ss-jp").await.unwrap();
    assert_eq!(resolved.as_deref(), Some("socks5h://127.0.0.1:42000"));

    app.post("/api/proxy/ss-jp/disable").await.assert_ok();
    app.post("/api/proxy/ss-jp/check").await.assert_unprocessable();
    assert_eq!(resolve_exit_listener("ss-jp").await.unwrap(), None);

    app.post("/api/proxy/ss-jp/enable").await.assert_ok();
    assert_eq!(
        resolve_exit_listener("ss-jp").await.unwrap().as_deref(),
        Some("socks5h://127.0.0.1:42000")
    );

    // Subscriptions CRUD.
    app.post("/api/proxy/subscriptions")
        .json(json!({
            "name": "sub-main",
            "url": "https://subs.example.com/list.txt",
        }))
        .await
        .assert_ok()
        .assert_json(json!({
            "name": "sub-main",
            "enabled": true,
            "node_count": 0,
        }));

    app.get("/api/proxy/subscriptions")
        .await
        .assert_ok()
        .assert_json_count_at("subscriptions", 1);

    app.delete("/api/proxy/subscriptions/sub-main")
        .await
        .assert_ok();
    app.delete("/api/proxy/subscriptions/sub-main")
        .await
        .assert_not_found();

    // Canary test: NO secret, password, private key, token, or controller secret
    // may appear in GET /api/proxy, GET /api/proxy/mihomo/preview, or SQLite tables.
    let list_resp = app.get("/api/proxy").await;
    list_resp.assert_ok();
    let list_text = list_resp.text();
    assert!(list_text.contains("ss-jp"));
    assert!(list_text.contains("socks5h://127.0.0.1:42000"));

    let preview_resp = app.get("/api/proxy/mihomo/preview").await;
    preview_resp.assert_ok();
    let preview_json = preview_resp.json();
    let preview_yaml = preview_json["yaml"].as_str().unwrap();
    assert!(!preview_yaml.contains("0.0.0.0"), "{preview_yaml}");
    assert!(!preview_yaml.contains("::"), "{preview_yaml}");
    assert!(preview_yaml.contains("external-controller: \"127.0.0.1:41999\""));
    assert!(preview_yaml.contains("secret: \"[redacted]\""));

    let canaries = [
        "CANARY_SS_PW_9911",
        "CANARY_WG_PRIV_KEY",
        "CANARY_OVPN_PASS",
        "CANARY_OVPN_KEY",
        "CANARY_WARP_PRIV_8811",
        "CANARY_WARP_TOK_4422",
    ];
    for canary in canaries {
        assert!(
            !list_text.contains(canary),
            "canary `{canary}` leaked in GET /api/proxy: {list_text}"
        );
        assert!(
            !preview_yaml.contains(canary),
            "canary `{canary}` leaked in mihomo preview: {preview_yaml}"
        );

        // Scan the actual SQLite database file bytes for every canary secret!
        let db_bytes = std::fs::read(&env.db_path).unwrap();
        let needle = canary.as_bytes();
        let found_in_db = db_bytes.windows(needle.len()).any(|w| w == needle);
        assert!(
            !found_in_db,
            "canary `{canary}` leaked into SQLite database file on disk"
        );
    }

    // Verify the WARP private key & token sealed in TestSecretStore never appear in API or DB.
    let sealed_map = env.vault.raw_snapshot();
    let warp_raw = sealed_map
        .get("proxy.warp.warp-near")
        .expect("WARP identity sealed in SecretStore");
    let warp_val: serde_json::Value = serde_json::from_str(warp_raw).unwrap();
    let warp_priv = warp_val["private_key"].as_str().unwrap().to_owned();
    let warp_tok = warp_val["token"].as_str().unwrap().to_owned();
    let db_bytes = std::fs::read(&env.db_path).unwrap();
    for secret in [&warp_priv, &warp_tok] {
        assert!(!list_text.contains(secret));
        assert!(!preview_yaml.contains(secret));
        assert!(!db_bytes.windows(secret.len()).any(|w| w == secret.as_bytes()));
    }

    // Delete proxy and confirm removal.
    app.delete("/api/proxy/ss-jp").await.assert_ok();
    app.delete("/api/proxy/ss-jp").await.assert_not_found();
    assert_eq!(resolve_exit_listener("ss-jp").await.unwrap(), None);
    })
    .await;
}

#[laravel::test]
async fn supervisor_restarts_crashed_child_with_backoff_up_to_cap_then_marks_unready() {
    let env = common::TestEnv::new();
    let app = env.build_app();

    let supervisor = Arc::new(Supervisor::with_policy(RestartPolicy {
        base_delay: Duration::from_millis(25),
        max_delay: Duration::from_millis(120),
        max_restarts: 3,
    }));

    app.scope(async || {
        // 1. Survives caller task drop: spawn a task that starts a real child and exits.
        let bg_sup = Arc::clone(&supervisor);
        let started = laravel::task::spawn(async move { bg_sup.start(long_running_spec("persistent")) })
            .await
            .expect("caller task joined")
            .expect("child started");
        assert!(started.pid.is_some());

        // Caller task is already dropped; child must remain running.
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            supervisor.is_running("persistent"),
            "supervised child must survive caller task dropping"
        );

        // Clean stop terminates it.
        assert!(supervisor.stop("persistent").await.unwrap());
        assert!(!supervisor.is_running("persistent"));

        // 2. Crash-restart with exponential backoff up to cap (3), then Unready.
        supervisor.start(crashing_spec("crasher")).unwrap();

        let reached_unready = wait_until_deadline(Duration::from_secs(10), || {
            supervisor.tick();
            supervisor
                .status("crasher")
                .is_some_and(|s| s.state.as_str() == "unready")
        })
        .await;

        let final_snap = supervisor.status("crasher").expect("crasher tracked");
        assert!(reached_unready, "crasher never transitioned to Unready: {final_snap:?}");
        assert_eq!(final_snap.restarts, 3, "must stop restarting at cap 3");

        // Subsequent ticks must NOT restart an Unready child.
        tokio::time::sleep(Duration::from_millis(120)).await;
        let report = supervisor.tick();
        assert!(report.restarted.is_empty());
        assert_eq!(supervisor.status("crasher").unwrap().restarts, 3);

        // 3. stop_all cleanly tears down multiple real children.
        supervisor.start(long_running_spec("child-a")).unwrap();
        supervisor.start(long_running_spec("child-b")).unwrap();
        supervisor.stop_all().await.unwrap();
        assert!(supervisor.list().is_empty());
    })
    .await;
}

#[laravel::test]
async fn unbound_vault_refuses_import_and_written_mihomo_config_respects_enabled_and_chains() {
    // 1. Default unbound SealsNothing refuses import with 422 rather than losing secrets.
    let unbound_dir = tempfile::tempdir().unwrap();
    let unbound_db = unbound_dir.path().join("unbound.sqlite");
    let unbound_app = Application::configure()
        .for_testing(unbound_dir.path())
        .with_envs([
            ("APP_ENV", "testing"),
            ("DB_CONNECTION", "sqlite"),
            ("DATABASE_URL", &format!("sqlite://{}?mode=rwc", unbound_db.display())),
            ("CACHE_STORE", "memory"),
            ("SESSION_DRIVER", "memory"),
            ("QUEUE_CONNECTION", "sync"),
        ])
        .with_providers(|providers| {
            providers.add(qgateway_proxy::ProxyServiceProvider);
        })
        .create();

    unbound_app.command("migrate").await.assert_successful();
    unbound_app
        .post("/api/proxy/import")
        .json(json!({
            "name": "ss-no-vault",
            "kind": "share_link",
            "link": "http://127.0.0.1:8080",
        }))
        .await
        .assert_unprocessable();

    // 2. Bound vault writes real mihomo.yaml inside config_dir with chain dialer-proxy,
    //    excludes disabled proxies, and preserves WARP identity across rebuilds.
    let env = common::TestEnv::new();
    let app = env.build_app_with_prober(common::FakeCheckProber::passing(3));
    app.command("migrate").await.assert_successful();

    app.post("/api/proxy/import")
        .json(json!({
            "name": "hop-a",
            "kind": "proxy_url",
            "url": "socks5h://127.0.0.1:9050",
        }))
        .await
        .assert_ok();

    app.post("/api/proxy/import")
        .json(json!({
            "name": "hop-b",
            "kind": "proxy_url",
            "url": "http://127.0.0.1:8080",
        }))
        .await
        .assert_ok();

    app.post("/api/proxy/import")
        .json(json!({
            "name": "chained-ab",
            "kind": "chain",
            "hops": ["hop-a", "hop-b"],
        }))
        .await
        .assert_ok();

    app.post("/api/proxy/import")
        .json(json!({
            "name": "warp-persist",
            "kind": "warp",
            "warp_identity": {
                "device_id": "dev-prereg-persist",
                "token": "CANARY_WARP_PERSIST_TOK",
                "private_key": "CANARY_WARP_PERSIST_PRIV",
                "public_key": "warp-pub-persist",
                "peer_public_key": qgateway_proxy::WARP_PEER_PUBLIC_KEY,
                "endpoint_v4": "162.159.192.1",
                "endpoint_v6": "2606:4700:d0::a29f:c001",
                "endpoint_port": 2408,
                "client_id": STANDARD.encode([1_u8, 2, 3]),
                "reserved": [1, 2, 3],
                "ipv4": "172.16.0.2",
                "ipv6": "2606:4700:110:8a36:df92:102a:9602:fa18",
                "registered_at": "2026-12-17T00:00:00Z"
            }
        }))
        .await
        .assert_ok();

    // Disable hop-b so it is omitted from generated mihomo.yaml.
    app.post("/api/proxy/hop-b/disable").await.assert_ok();

    let service = app.resolve::<qgateway_proxy::ProxyService>().await;
    let stable_secret = service.controller_secret().await.unwrap();
    let written_path = app
        .scope(async || {
            let cfg = service.build_mihomo_config().await.unwrap();
            assert_eq!(cfg.secret, stable_secret);
            service.write_mihomo_config(&cfg).unwrap()
        })
        .await;

    assert!(written_path.starts_with(&env.config_dir));
    let yaml = std::fs::read_to_string(&written_path).unwrap();
    assert!(!yaml.contains("0.0.0.0"), "{yaml}");
    assert!(yaml.contains(&format!("secret: \"{stable_secret}\"")), "{yaml}");
    assert!(yaml.contains("dialer-proxy: \"hop-a\""), "{yaml}");
    assert!(yaml.contains("warp-persist"), "{yaml}");
    assert!(
        !yaml.contains("127.0.0.1:8080"),
        "disabled proxy hop-b must not be written to active mihomo.yaml: {yaml}"
    );

    // Deleting warp-persist forgets its sealed WARP identity too.
    app.delete("/api/proxy/warp-persist").await.assert_ok();
    assert!(!env.vault.raw_snapshot().contains_key("proxy.warp.warp-persist"));
}

#[laravel::test]
async fn mihomo_preview_uses_stable_controller_secret_across_requests() {
    let env = common::TestEnv::new();
    let app = env.build_app();
    app.command("migrate").await.assert_successful();

    let service = app.resolve::<qgateway_proxy::ProxyService>().await;
    assert!(
        !env.vault
            .raw_snapshot()
            .contains_key(qgateway_proxy::MIHOMO_CONTROLLER_SECRET_KEY),
        "controller secret should be generated lazily on first use"
    );

    let resp1 = app.get("/api/proxy/mihomo/preview").await;
    resp1.assert_ok();
    let body1 = resp1.text();
    let yaml1 = resp1.json()["yaml"].as_str().unwrap().to_owned();

    let secret_after_first = env
        .vault
        .raw_snapshot()
        .get(qgateway_proxy::MIHOMO_CONTROLLER_SECRET_KEY)
        .cloned()
        .expect("mihomo_preview must seal the stable controller secret in SecretStore");
    assert_eq!(secret_after_first.len(), 32);

    let resp2 = app.get("/api/proxy/mihomo/preview").await;
    resp2.assert_ok();
    let body2 = resp2.text();
    let yaml2 = resp2.json()["yaml"].as_str().unwrap().to_owned();

    let secret_after_second = env
        .vault
        .raw_snapshot()
        .get(qgateway_proxy::MIHOMO_CONTROLLER_SECRET_KEY)
        .cloned()
        .expect("controller secret must stay sealed across requests");

    assert_eq!(yaml1, yaml2);
    assert_eq!(
        secret_after_first, secret_after_second,
        "mihomo_preview must never rotate the controller secret per request"
    );
    assert_eq!(service.controller_secret().await.unwrap(), secret_after_first);
    assert!(yaml1.contains("secret: \"[redacted]\""), "{yaml1}");
    assert!(!yaml1.contains("0.0.0.0"), "{yaml1}");
    assert!(
        !body1.contains(&secret_after_first),
        "controller secret leaked in preview"
    );
    assert!(
        !body2.contains(&secret_after_first),
        "controller secret leaked in preview"
    );

    // Unbound vault refuses to mint or return an unsealed controller secret.
    let unbound = qgateway_proxy::ProxyService::default_unbound();
    assert!(
        unbound.controller_secret().await.is_err(),
        "unbound SecretStore must return an explicit error for controller_secret"
    );

    // When an explicit OfflineWarpRegistrar is bound on ProxyService, omitting
    // `warp_identity` registers once and seals it cleanly without network I/O.
    let offline_env = common::TestEnv::new();
    let offline_service =
        qgateway_proxy::ProxyService::new(Arc::clone(&offline_env.vault) as Arc<dyn qgateway_proxy::SecretStore>)
            .with_config_dir(offline_env.config_dir.clone())
            .with_warp_registrar(Arc::new(qgateway_proxy::OfflineWarpRegistrar));
    let offline_app = Application::configure()
        .for_testing(offline_env.dir.path())
        .with_envs([
            ("APP_ENV", "testing"),
            ("APP_DEBUG", "true"),
            ("DB_CONNECTION", "sqlite"),
            ("DATABASE_URL", &offline_env.database_url()),
            ("CACHE_STORE", "memory"),
            ("SESSION_DRIVER", "memory"),
            ("QUEUE_CONNECTION", "sync"),
        ])
        .with_providers(|providers| {
            providers.add(qgateway_proxy::ProxyServiceProvider);
        })
        .with_services(|services| {
            services.instance(offline_service);
        })
        .create();
    offline_app.command("migrate").await.assert_successful();

    offline_app
        .post("/api/proxy/import")
        .json(json!({
            "name": "warp-offline",
            "kind": "warp",
        }))
        .await
        .assert_ok()
        .assert_json_path("kind", "warp");
    assert!(offline_env.vault.raw_snapshot().contains_key("proxy.warp.warp-offline"));
}

#[laravel::test]
async fn reconcile_mihomo_handles_missing_binary_start_restart_and_stop() {
    let env = common::TestEnv::new();
    let app = env.build_app();
    let supervisor = Arc::clone(app.resolve::<qgateway_proxy::ProxyService>().await.supervisor());
    app.command("migrate").await.assert_successful();

    #[cfg(windows)]
    let make_fake_binary = |dir: &std::path::Path, name: &str| -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::copy(r"C:\Windows\System32\ping.exe", &path).expect("copy ping.exe as fake mihomo binary");
        path
    };
    #[cfg(not(windows))]
    let make_fake_binary = |dir: &std::path::Path, name: &str| -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::copy("/usr/bin/tail", &path).expect("copy tail as fake mihomo binary");
        path
    };

    let bin_a = make_fake_binary(
        env.dir.path(),
        if cfg!(windows) {
            "fake-mihomo-a.exe"
        } else {
            "fake-mihomo-a"
        },
    );
    let bin_b = make_fake_binary(
        env.dir.path(),
        if cfg!(windows) {
            "fake-mihomo-b.exe"
        } else {
            "fake-mihomo-b"
        },
    );
    let missing_bin = env.dir.path().join("does-not-exist-mihomo");

    app.scope(async || {
        let service = app.resolve::<qgateway_proxy::ProxyService>().await;

        // 1. Missing binary returns Ok(None) cleanly without erroring or spawning.
        let res = service.reconcile_mihomo(&missing_bin).await.unwrap();
        assert!(res.is_none());
        assert!(!service.supervisor().is_running("mihomo"));

        // 2. Import an enabled proxy -> reconcile starts mihomo and writes confined mihomo.yaml.
        app.post("/api/proxy/import")
            .json(json!({
                "name": "ss-reconcile",
                "kind": "proxy_url",
                "url": "socks5h://127.0.0.1:9050",
            }))
            .await
            .assert_ok();

        let snap_a = service
            .reconcile_mihomo(&bin_a)
            .await
            .unwrap()
            .expect("mihomo started for enabled proxy");
        assert_eq!(snap_a.name, "mihomo");
        assert_eq!(snap_a.state, qgateway_proxy::ProcessState::Running);
        assert!(snap_a.pid.is_some());
        assert!(service.supervisor().is_running("mihomo"));

        let cfg_path = env.config_dir.join("mihomo.yaml");
        assert!(cfg_path.is_file());
        let yaml = std::fs::read_to_string(&cfg_path).unwrap();
        let stable_secret = service.controller_secret().await.unwrap();
        assert!(yaml.contains(&format!("secret: \"{stable_secret}\"")), "{yaml}");
        assert!(!yaml.contains("0.0.0.0"), "{yaml}");

        // 3. Reconciling with a different binary stops the old process and restarts cleanly.
        let snap_b = service
            .reconcile_mihomo(&bin_b)
            .await
            .unwrap()
            .expect("mihomo restarted for updated binary");
        assert_eq!(snap_b.state, qgateway_proxy::ProcessState::Running);
        assert!(snap_b.pid.is_some());
        assert_ne!(snap_a.pid, snap_b.pid);

        // 4. Disabling the only proxy stops supervised mihomo cleanly and returns Ok(None).
        app.post("/api/proxy/ss-reconcile/disable").await.assert_ok();
        let stopped = service.reconcile_mihomo(&bin_b).await.unwrap();
        assert!(stopped.is_none());
        assert!(!service.supervisor().is_running("mihomo"));

        // 5. Re-enable starts it again; deleting stops it cleanly.
        app.post("/api/proxy/ss-reconcile/enable").await.assert_ok();
        let restarted = service.reconcile_mihomo(&bin_b).await.unwrap();
        assert!(restarted.is_some());
        assert!(service.supervisor().is_running("mihomo"));

        app.delete("/api/proxy/ss-reconcile").await.assert_ok();
        assert!(!service.supervisor().is_running("mihomo"));

        service.supervisor().stop_all().await.unwrap();
    })
    .await;

    supervisor.stop_all().await.unwrap();
}

#[laravel::test]
async fn server_tick_starts_enabled_mihomo_when_no_child_is_managed() {
    let env = common::TestEnv::new();
    let app = env.build_app();
    let supervisor = Arc::clone(app.resolve::<qgateway_proxy::ProxyService>().await.supervisor());
    app.command("migrate").await.assert_successful();

    // Import while the binary is absent: the handler cannot start mihomo.
    app.post("/api/proxy/import")
        .json(json!({
            "name": "ss-tick",
            "kind": "proxy_url",
            "url": "socks5h://127.0.0.1:9050",
        }))
        .await
        .assert_ok();
    assert!(!supervisor.is_running("mihomo"));

    #[cfg(windows)]
    let fake_bin = env.config_dir.join("bin").join("mihomo.exe");
    #[cfg(not(windows))]
    let fake_bin = env.config_dir.join("bin").join("mihomo");
    std::fs::create_dir_all(fake_bin.parent().unwrap()).unwrap();
    #[cfg(windows)]
    std::fs::copy(r"C:\Windows\System32\ping.exe", &fake_bin).expect("copy ping.exe as fake mihomo binary");
    #[cfg(not(windows))]
    std::fs::copy("/usr/bin/tail", &fake_bin).expect("copy tail as fake mihomo binary");

    // The server tick (every 2 s in the Host) starts mihomo for enabled
    // Proxies once the binary exists and the vault is open.
    app.tick("proxy:supervisor").await.unwrap();
    assert!(
        supervisor.is_running("mihomo"),
        "a server tick must start mihomo for enabled Proxies"
    );
    let first_pid = supervisor.status("mihomo").unwrap().pid;

    // A healthy child is left alone.
    app.tick("proxy:supervisor").await.unwrap();
    assert_eq!(supervisor.status("mihomo").unwrap().pid, first_pid);

    app.delete("/api/proxy/ss-tick").await.assert_ok();
    assert!(!supervisor.is_running("mihomo"));
    supervisor.stop_all().await.unwrap();
}

#[laravel::test]
async fn the_host_supervises_a_psiphon_child_per_enabled_proxy() {
    let env = common::TestEnv::new();
    let app = env.build_app();
    let supervisor = Arc::clone(app.resolve::<qgateway_proxy::ProxyService>().await.supervisor());
    app.command("migrate").await.assert_successful();

    // A stand-in for the Owner's Psiphon client: a program that ignores its
    // arguments and stays alive, since the real client is never downloaded.
    #[cfg(windows)]
    let fake_client = {
        let path = env.dir.path().join("fake-psiphon.bat");
        std::fs::write(&path, "@echo off\r\nping 127.0.0.1 -n 30 > NUL\r\n").unwrap();
        path
    };
    #[cfg(not(windows))]
    let fake_client = {
        use std::os::unix::fs::PermissionsExt;
        let path = env.dir.path().join("fake-psiphon");
        std::fs::write(&path, "#!/bin/sh\nsleep 30\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    };

    app.scope(async || {
        // Imported with a binary that is not there: stored, and no child.
        let missing = env.dir.path().join("no-such-psiphon");
        app.post("/api/proxy/import")
            .json(json!({
                "name": "ps-supervised",
                "kind": "psiphon",
                "binary_path": missing.to_string_lossy(),
                "region": "US",
                "config": qgateway_proxy::public_test_placeholder_config("US", 42020),
            }))
            .await
            .assert_ok();
        assert!(!supervisor.is_running("ps-supervised"));

        // The Owner supplies the client: importing with a binary that is
        // present starts one child under the Proxy's own name, with a
        // confined config that pins loopback and the managed port.
        app.delete("/api/proxy/ps-supervised").await.assert_ok();
        app.post("/api/proxy/import")
            .json(json!({
                "name": "ps-supervised",
                "kind": "psiphon",
                "binary_path": fake_client.to_string_lossy(),
                "region": "US",
                "config": qgateway_proxy::public_test_placeholder_config("US", 42020),
            }))
            .await
            .assert_ok();

        assert!(
            supervisor.is_running("ps-supervised"),
            "an enabled Psiphon Proxy with its binary present is supervised"
        );
        let snapshot = supervisor.status("ps-supervised").expect("child is managed");
        assert_eq!(snapshot.state, qgateway_proxy::ProcessState::Running);
        let pid = snapshot.pid.expect("a real process");
        assert!(process_exists(pid), "the Psiphon child is a live OS process");

        let written = std::fs::read_to_string(env.config_dir.join("psiphon-ps-supervised.conf")).unwrap();
        let rendered: serde_json::Value = serde_json::from_str(&written).unwrap();
        assert_eq!(rendered["EgressRegion"], "US");
        assert!(rendered.get("ListenInterface").is_none(), "{written}");
        assert!(!written.contains("0.0.0.0"), "{written}");
        assert!(std::fs::metadata(env.config_dir.join("psiphon-ps-supervised-data")).is_ok());

        // The server tick leaves a healthy child alone.
        let first_pid = snapshot.pid;
        app.tick("proxy:supervisor").await.unwrap();
        assert_eq!(supervisor.status("ps-supervised").unwrap().pid, first_pid);

        // Disabling the Proxy stops its child; deleting it forgets the child.
        app.post("/api/proxy/ps-supervised/disable").await.assert_ok();
        assert!(!supervisor.is_running("ps-supervised"));

        app.post("/api/proxy/ps-supervised/enable").await.assert_ok();
        assert!(supervisor.is_running("ps-supervised"));

        app.delete("/api/proxy/ps-supervised").await.assert_ok();
        assert!(!supervisor.is_running("ps-supervised"));
        assert!(supervisor.status("ps-supervised").is_none());
    })
    .await;

    supervisor.stop_all().await.unwrap();
}

/// A chain must never use a chain as a hop: the second chain's outbound
/// would dial through the first chain's listener, itself dialling through its
/// entry, so the real path would be three hops. `validate_two_hop_chain`
/// documents that rule; this pins it through the Interface, for a chain in
/// either position, and checks nothing was stored.
#[laravel::test]
async fn a_chain_cannot_use_a_chain_as_a_hop() {
    let env = common::TestEnv::new();
    let app = env.build_app();
    app.command("migrate").await.assert_successful();

    app.scope(async || {
        for (name, port) in [("hop-a", 9051), ("hop-b", 9052)] {
            app.post("/api/proxy/import")
                .json(json!({ "name": name, "kind": "proxy_url", "url": format!("socks5h://127.0.0.1:{port}") }))
                .await
                .assert_ok();
        }

        let first = app
            .post("/api/proxy/import")
            .json(json!({ "name": "chain-one", "kind": "chain", "hops": ["hop-a", "hop-b"] }))
            .await;
        assert_eq!(first.status(), 200, "first chain: {}", first.text());

        for (hops, position) in [
            (vec!["chain-one", "hop-b"], "entry"),
            (vec!["hop-a", "chain-one"], "exit"),
        ] {
            let refused = app
                .post("/api/proxy/import")
                .json(json!({ "name": "chain-two", "kind": "chain", "hops": hops }))
                .await;
            assert_eq!(
                refused.status(),
                422,
                "a chain whose {position} is a chain must be refused: {}",
                refused.text()
            );
            assert!(
                refused.text().contains("`chain-one`") && refused.text().contains("another chain"),
                "the refusal names the hop and the reason: {}",
                refused.text()
            );
        }

        let listed = app.get("/api/proxy").await.assert_ok().json();
        let names: Vec<String> = listed["proxies"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["name"].as_str().unwrap().to_owned())
            .collect();
        assert!(!names.contains(&"chain-two".to_owned()), "{names:?}");
    })
    .await;
}
/// Whether a process with this pid still exists, from the operating system.
#[cfg(not(windows))]
fn process_exists(pid: u32) -> bool {
    // The system `kill` with signal 0 probes for a process without
    // delivering anything, and needs no crate for it.
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(windows)]
fn process_exists(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    // SAFETY: `process` is checked for null before use and closed afterwards.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return false;
        }
        let mut code: u32 = 0;
        let state = GetExitCodeProcess(process, &mut code);
        CloseHandle(process);
        // `STILL_ACTIVE` (259) is the code a running process answers with.
        state != 0 && code == 259
    }
}

/// Environment variable that turns this test binary into the crashing Host.
#[cfg(windows)]
const JOB_HELPER_PID_FILE: &str = "QGATEWAY_PROXY_JOB_HELPER";

/// A supervised child dies with its Host on Windows, even when the Host dies
/// without running its shutdown: the system closes the Job Object's last
/// handle and `KILL_ON_JOB_CLOSE` ends the child.
///
/// The helper is this test binary run again with `QGATEWAY_PROXY_JOB_HELPER`
/// naming a pid file: it starts a supervised child, writes the pid, and
/// exits at once, so no `Drop` ever runs.
#[test]
fn supervised_child_dies_when_its_host_dies() {
    #[cfg(not(windows))]
    {
        eprintln!("skipped: Job Objects are Windows only; on Unix the process group covers this");
    }

    #[cfg(windows)]
    {
        if let Ok(pid_path) = std::env::var(JOB_HELPER_PID_FILE) {
            helper_host_that_crashes(std::path::Path::new(&pid_path));
        }

        let dir = tempfile::tempdir().unwrap();
        let pid_path = dir.path().join("child.pid");

        let mut host = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "supervised_child_dies_when_its_host_dies", "--nocapture"])
            .env(JOB_HELPER_PID_FILE, &pid_path)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();

        let child_pid = loop {
            if let Ok(text) = std::fs::read_to_string(&pid_path)
                && let Ok(pid) = text.trim().parse::<u32>()
            {
                break pid;
            }
            assert!(
                host.try_wait().unwrap().is_none(),
                "helper Host exited before starting a supervised child"
            );
            std::thread::sleep(Duration::from_millis(20));
        };

        // The helper exits by itself right after writing the pid.
        let status = host.wait().unwrap();
        assert!(status.success(), "helper Host must exit cleanly: {status}");

        // Windows closes the Job handle as the helper tears down, which
        // ends the child. Give it a moment, then require it gone.
        let deadline = Instant::now() + Duration::from_secs(10);
        while process_exists(child_pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            !process_exists(child_pid),
            "supervised child (pid {child_pid}) must die with its Host"
        );
    }
}

/// The body the helper process runs: a Host that starts one supervised child
/// and then dies without dropping anything.
#[cfg(windows)]
fn helper_host_that_crashes(pid_path: &std::path::Path) -> ! {
    use std::io::Write as _;

    let dir = tempfile::tempdir().unwrap();
    let app = laravel::Application::configure()
        .for_testing(dir.path())
        .with_envs([
            ("APP_ENV", "testing"),
            ("CACHE_STORE", "memory"),
            ("SESSION_DRIVER", "memory"),
            ("QUEUE_CONNECTION", "sync"),
        ])
        .with_providers(|providers| {
            providers.add(qgateway_proxy::ProxyServiceProvider);
        })
        .create();

    tokio::runtime::Runtime::new().unwrap().block_on(async {
        app.scope(async || {
            let supervisor = Supervisor::new();
            let started = supervisor.start(long_running_spec("orphan")).expect("child started");
            let pid = started.pid.expect("child has a pid");
            let mut file = std::fs::File::create(pid_path).unwrap();
            writeln!(file, "{pid}").unwrap();
            file.sync_all().unwrap();
            // Keep the Supervisor alive past the exit below: only the
            // Job Object may be what ends this child.
            std::mem::forget(supervisor);

            // Exit from inside the scope: returning would tear the runtime
            // down, and the framework kills a child when its task is aborted.
            std::process::exit(0)
        })
        .await;
    });

    unreachable!("helper exits inside app.scope")
}
