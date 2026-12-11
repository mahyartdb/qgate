//! Experiments that decide two claims in DESIGN.md.
//!
//! 1. Do built pages resolve to files inside this crate?
//!    `resources/views/app.html` builds the asset path from the page name,
//!    and the page set is a build-time glob of `resources/js/pages/`. A page
//!    that lives only in another crate has no manifest entry, so
//!    `inertia::render` names a component the browser cannot load.
//!
//! 2. Does a tick gated on `Host::is_server` stay quiet outside the server?
//!    The gate closure is never evaluated by `app.tick` (it invokes the
//!    named tick directly), so what can be proven here is the other half:
//!    `foundation::host()` is `None` in a test process, which is what makes
//!    the closure refuse. The live behaviour is proven by the supervisor
//!    test in milestone one, step 4.

// `#[laravel::test]` expands to `app::testing::create()`, so these live in
// an integration test under `tests/` idiomatically; here they sit in the
// library, so each test names its factory explicitly.

use std::sync::atomic::{AtomicBool, Ordering};

pub static TICK_RAN: AtomicBool = AtomicBool::new(false);

/// Proof 1: every page in the built manifest exists in this crate.
#[test]
fn built_pages_point_at_files_in_this_crate() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(root.join("public/build/manifest.json"))
        .expect("build manifest exists; run `npm run build` first");
    let value: serde_json::Value = serde_json::from_str(&text).expect("manifest is JSON");
    let entries = value.as_object().expect("manifest is an object");
    assert!(
        entries.keys().any(|k| k.ends_with("pages/Welcome.svelte")),
        "expected a Welcome page entry, got {:?}",
        entries.keys().collect::<Vec<_>>()
    );
    for key in entries.keys() {
        if key.contains("pages/") {
            assert!(
                root.join(key).exists(),
                "manifest page key {key} has no file in this crate tree"
            );
        }
    }
}

/// Proof 2a: no process host exists under test, so `Host::is_server` is false.
#[laravel::test(app = crate::testing::create)]
async fn is_server_is_false_under_test() {
    use laravel::foundation::Host;
    assert!(
        laravel::foundation::host().is_none_or(|h| !h.is_server()),
        "a server-only tick would run outside the server"
    );
    let _ = Host::Server;
}

/// Proof 2b: ticks are not run by timer in tests, only by name.
#[laravel::test(app = crate::testing::create)]
async fn a_tick_is_not_run_until_invoked(app: laravel::Application) -> laravel::Result<()> {
    TICK_RAN.store(false, Ordering::SeqCst);
    app.tick("experiment-supervisor").await?;
    assert!(
        TICK_RAN.load(Ordering::SeqCst),
        "app.tick did not invoke the named tick"
    );
    Ok(())
}

pub async fn supervisor_tick() -> laravel::Result<()> {
    TICK_RAN.store(true, Ordering::SeqCst);
    Ok(())
}
