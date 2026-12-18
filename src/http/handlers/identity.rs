use laravel::http::Request;
use laravel::inertia::{self, Page, props};

/// The Identity page: generate one and display the Result immediately.
///
/// Identity keeps nothing in the database (PRODUCT.md). When the Owner
/// submits the form, `POST /api/identity/generate` answers with JSON that
/// the Svelte page renders directly; `latest` stays optional for any
/// server-side flash handoff.
pub async fn show(request: Request) -> Page {
    let latest: Option<serde_json::Value> = request
        .session()
        .ok()
        .and_then(|session| session.get::<String>("identity"))
        .and_then(|raw| serde_json::from_str(&raw).ok());

    inertia::render("Identity/Index", props! { latest => latest })
}
