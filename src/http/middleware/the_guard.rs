use laravel::http::{Next, Request, Response};

/// The Console's write methods, the ones the Guard's body rules watch.
fn is_write(method: &str) -> bool {
    matches!(method, "POST" | "PUT" | "PATCH" | "DELETE")
}

/// The origins the Console serves on. `start` tells the Host the address
/// it was given through `APP_URL`, so `qgateway start --port <other>`
/// serves the Console on that port too; `.env` names the default. Both
/// are the Console's own origin, and a write from either is accepted.
fn console_origins() -> Vec<String> {
    let config = laravel::config();
    let mut origins = Vec::with_capacity(2);
    let url = config.app.url.trim_end_matches('/');
    if url.starts_with("http://") || url.starts_with("https://") {
        origins.push(url.to_owned());
    }
    let from_server = format!("http://{}:{}", config.server.host, config.server.port);
    if !origins.contains(&from_server) {
        origins.push(from_server);
    }
    origins
}

/// The Guard (DESIGN.md §4), on every Console route.
///
/// The framework carries two of the table's rules already: the trusted-
/// `Host` check runs in production, and CORS is closed. This middleware
/// carries the ones a browser can break and the framework cannot see:
///
/// - A `POST`, `PUT`, `PATCH` or `DELETE` may come only from the
///   Console's own origin. `Origin: null` is a refusal: a sandboxed
///   frame, a redirected form, or a tool lying about itself.
/// - A write carrying `Sec-Fetch-Site: cross-site` is refused, whatever
///   its `Origin` says: that header is set by the browser and a page
///   cannot fake it.
/// - A write must say `application/json`. The Console speaks JSON; a
///   plain HTML form, which cannot send JSON, cannot drive a write.
/// - A WebSocket upgrade is refused on every route: the Interface has no
///   socket, so an upgrade is not a person, it is a probe.
///
/// A read is answered whatever its `Origin`: the Interface has nothing to
/// hide from the person at this machine, and CORS keeps a foreign
/// website from reading the answer.
///
/// **Stated plainly:** the Guard stops browsers. It does not stop a
/// program already running as the Owner.
#[laravel::http::middleware]
pub async fn guard(request: Request, next: Next) -> laravel::Result<Response> {
    if request
        .header("upgrade")
        .is_some_and(|value| value.eq_ignore_ascii_case("websocket"))
    {
        laravel::abort!(403);
    }

    if is_write(request.method().as_str()) {
        match request.header("origin") {
            // No `Origin`: not a browser. The Interface accepts it and it
            // never carries a Session.
            None => {}
            Some("null") => laravel::abort!(403),
            Some(origin) if console_origins().iter().any(|own| own == origin) => {}
            Some(_) => laravel::abort!(403),
        }

        if request
            .header("sec-fetch-site")
            .is_some_and(|site| site.eq_ignore_ascii_case("cross-site"))
        {
            laravel::abort!(403);
        }

        if request.header("content-type") != Some("application/json") {
            laravel::abort!(403);
        }
    }

    Ok(next.run(request).await)
}
