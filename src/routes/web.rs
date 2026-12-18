use laravel::auth::{Authenticate, RedirectIfAuthenticated};
use laravel::prelude::*;

use crate::http::handlers::{capabilities, client_keys, console, home, identity, log_page, login, password, settings};
use crate::http::middleware::{require_key_if_enabled, unlocked};

pub fn routes(route: &mut Router) {
    // The Owner's pages: a guest is sent to the login page, and the page
    // they asked for is kept for when they come back. Then the lock: a
    // logged-in Owner whose vault is shut is sent there too, to give the
    // Password again.
    route.middleware((Authenticate, unlocked)).group(|route| {
        route.get("/", home::show);
        route.post("/logout", login::logout);

        // Console (J8): run any Request by hand with the Owner's Session.
        route.get("/console", console::show);

        // Settings: page, live Setting save, and browser Password change
        // (re-wraps the vault data key and invalidates other Sessions).
        route.get("/settings", settings::show);
        route.post("/settings/password", password::update);
        route.post("/api/settings", settings::save);

        // The Log: what the Owner did, newest first.
        route.get("/log", log_page::show);

        // Capability pages (every page owned by the application crate).
        route.get("/identity", identity::show);
        route.get("/llm", capabilities::llm_index);
        route.get("/mail", capabilities::mail_index);
        route.get("/proxy", capabilities::proxy_index);
        route.get("/relay", capabilities::relay_index);

        // Client Keys for the "require a Key locally" switch.
        route.middleware(require_key_if_enabled).group(|route| {
            route.get("/api/client-keys", client_keys::index);
            route.post("/api/client-keys", client_keys::create);
            route.delete("/api/client-keys/{id}", client_keys::delete);
        });
    });

    // The login form: for guests only. An Owner who opens it is sent on.
    route.middleware(RedirectIfAuthenticated).group(|route| {
        route.get("/login", login::show_login);
    });

    route.post("/login", login::login);

    route.fallback(async || laravel::abort(404));
}
