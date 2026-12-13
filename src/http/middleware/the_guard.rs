use laravel::http::{Next, Request, Response};

/// The Console's write methods, the ones the Guard's body rules watch.
fn is_write(method: &str) -> bool {
    matches!(method, "POST" | "PUT" | "PATCH" | "DELETE")
}

/// The Console's own origin: the address the Host serves on. A browser
/// running the Console as intended sends exactly this in `Origin`.
fn console_origin() -> String {
    let server = &laravel::config().server;
    format!("http://{}:{}", server.host, server.port)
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
            Some(origin) if origin == console_origin() => {}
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
