use laravel::container::Registrar;
use laravel::cookie::EncryptCookies;
use laravel::foundation::ServiceProvider;
use laravel::http::MiddlewareGroup;
use laravel::routing::Router;
use laravel::session::StartSession;

/// Identity's routes, under the Interface's `/api` prefix (DESIGN.md §8).
///
/// One group, the one DESIGN §8 asks the spike to prove: the Console
/// sends the same Requests with its Session, a Client sends them with
/// none, and both reach the same handler. The `web` group's session
/// machinery minus its CSRF: a Client cannot carry a token, so the
/// SameSite=Lax session cookie and the Guard (which runs globally) are
/// the write protection, exactly as the s4 table states. The Log row is
/// written by the application's global middleware, so no surface can
/// forget it.
fn routes(route: &mut Router) {
    route
        .middleware(
            MiddlewareGroup::new()
                .with(EncryptCookies::default())
                .with(StartSession),
        )
        .group(|route| {
            route.post("/identity/generate", handler::generate);
        });
}

/// The Identity Capability's provider: routes only. Identity keeps
/// nothing, so there are no migrations, no services and no pages here;
/// the application crate owns the page and the Menu entry, as it owns
/// every page.
#[derive(Debug)]
pub struct IdentityServiceProvider;

impl ServiceProvider for IdentityServiceProvider {
    fn register(&self, app: &mut Registrar) {
        app.routing().api(routes);
    }
}

/// `POST /api/identity/generate`: one Generated Identity, as JSON.
///
/// The handler is thin on purpose: the Request is one ask, `run`, and
/// every surface — the Interface here, the Console through the same
/// route, the Command through the same HTTP path — gets the same JSON
/// back, because they all reach this one function (DESIGN.md §3).
pub mod handler {
    use axum::Json;
    use serde_json::json;

    use crate::request::GenerateIdentity;

    pub async fn generate() -> laravel::Result<Json<serde_json::Value>> {
        let identity = GenerateIdentity::run().await?;
        let value = json!({
            "first_name": identity.first_name,
            "last_name": identity.last_name,
            "username": identity.username,
            "password": identity.password,
        });
        Ok(Json(value))
    }
}
