use laravel::prelude::*;

use crate::http::handlers::{login, welcome};

pub fn routes(route: &mut Router) {
    route.get("/", welcome::show);
    route.post("/login", login::login);

    route.fallback(async || laravel::abort(404));
}
