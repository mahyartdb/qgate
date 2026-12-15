use laravel::auth::{Authenticate, RedirectIfAuthenticated};
use laravel::prelude::*;

use crate::http::handlers::{home, identity, log_page, login, settings};
use crate::http::middleware::unlocked;

pub fn routes(route: &mut Router) {
    // The Owner's pages: a guest is sent to the login page, and the page
    // they asked for is kept for when they come back. Then the lock: a
    // logged-in Owner whose vault is shut is sent there too, to give the
    // Password again.
    route.middleware((Authenticate, unlocked)).group(|route| {
        route.get("/", home::show);
        route.post("/logout", login::logout);

        // Settings: the page and its save. The save is a Console write
        // through the Interface's own path, in the one group DESIGN.md
        // §8 asks for: Session, CSRF, the Guard and the lock, so the
        // Console's POST and a Client's POST reach the same handler.
        route.get("/settings", settings::show);
        route.post("/api/settings", settings::save);

        // The Log: what the Owner did, newest first.
        route.get("/log", log_page::show);

        // Identity: the page. Its Request is registered by the
        // Capability's provider, under /api/identity.
        route.get("/identity", identity::show);
    });

    // The login form: for guests only. An Owner who opens it is sent on.
    route.middleware(RedirectIfAuthenticated).group(|route| {
        route.get("/login", login::show_login);
    });

    route.post("/login", login::login);

    route.fallback(async || laravel::abort(404));
}
