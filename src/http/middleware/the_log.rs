use laravel::db;
use laravel::http::{Next, Request, Response};

/// The Owner's action log (DESIGN.md §10): one row per accepted action,
/// what the Log page shows. The row says what was done, never what was
/// in it — no prompt, no answer, no body, no secret. The middleware
/// writes it so a handler cannot forget.
///
/// A body's values cannot be read here, and must not be: the row's
/// action word and surface say enough. For Settings the action is
/// `settings.update`; a Capability's Request logs its own full name.
#[laravel::http::middleware]
pub async fn log_action(request: Request, next: Next) -> laravel::Result<Response> {
    let path = request.uri().path();
    // `/v1/*` traffic writes to `llm_requests` with retention pruning
    // (DESIGN.md §10), and bulk mail ingest does not belong in the
    // management action log.
    if path.starts_with("/v1/") || path == "/api/mail/ingest" {
        return Ok(next.run(request).await);
    }

    let action = action_of(&request);
    let surface = surface_of(&request);
    let wrote = is_write(request.method().as_str());

    let response = next.run(request).await;

    // Only an accepted action is recorded: a 2xx answer, or the 3xx
    // redirect a handler answers a write with (the codebase's PRG
    // idiom). A refused write — 4xx, or a login bounced back to `/login` —
    // never happened, so there is nothing to log.
    let refused_login = action == "login"
        && response
            .headers()
            .get("location")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|location| location == "/login" || location.ends_with("/login"));
    let accepted = !refused_login && (response.status().is_success() || response.status().is_redirection());
    if accepted && wrote {
        let now = laravel::now();
        db::query!(
            "INSERT INTO requests_log (action, surface, created_at, updated_at) \
             VALUES ({action}, {surface}, {now}, {now})"
        )
        .statement()
        .await?;
    }

    Ok(response)
}

/// The Console's write methods, the ones an Owner's action is.
fn is_write(method: &str) -> bool {
    matches!(method, "POST" | "PUT" | "PATCH" | "DELETE")
}

/// The action word, from the method and the path. An Interface Request
/// `/api/<capability>/<request>` logs its full name, `identity.generate`
/// (DESIGN.md §3: the Log writes the Request's name). A shell write's
/// path has no Request, so it logs what was done: `settings.update`.
fn action_of(request: &Request) -> String {
    let path = request.uri().path().trim_matches('/').to_owned();
    let segments: Vec<&str> = path.split('/').collect();

    let write_suffix = match request.method().as_str() {
        "POST" | "PUT" | "PATCH" => "update",
        "DELETE" => "delete",
        method => return format!("{path}.{method}"),
    };

    // `/api/settings` is a shell write with no Request word; every
    // longer api path is a Capability's Request.
    if segments.first() == Some(&"api") && segments.len() == 2 {
        return format!("{}.{}", segments[1], write_suffix);
    }
    if segments.first() == Some(&"api") && segments.len() >= 3 {
        return segments[1..].join(".");
    }

    // A shell page's write: `login`, `logout`, or the Password change on
    // the Settings page, `settings.password`.
    segments.join(".")
}

/// Which surface wrote the row: the Console when the request carried a
/// Session, the Interface when it did not (DESIGN.md §3). An `Origin`
/// header always rides a browser, so the session, not the origin, is
/// the mark.
fn surface_of(request: &Request) -> &'static str {
    if request.extension::<laravel::session::Session>().is_some() {
        "console"
    } else {
        "interface"
    }
}
