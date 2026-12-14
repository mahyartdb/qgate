use laravel::auth::{Authenticate, RedirectIfAuthenticated};
use laravel::prelude::*;

use crate::http::handlers::{home, login};
use crate::http::middleware::unlocked;

pub fn routes(route: &mut Router) {
    // The Owner's pages: a guest is sent to the login page, and the page
    // they asked for is kept for when they come back. Then the lock: a
    // logged-in Owner whose vault is shut is sent there too, to give the
    // Password again.
    route.middleware((Authenticate, unlocked)).group(|route| {
        route.get("/", home::show);
        route.post("/logout", login::logout);
    });

    // The login form: for guests only. An Owner who opens it is sent on.
    route.middleware(RedirectIfAuthenticated).group(|route| {
        route.get("/login", login::show_login);
    });

    route.post("/login", login::login);

    route.fallback(async || laravel::abort(404));
}
