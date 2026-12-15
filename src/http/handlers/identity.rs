use laravel::inertia::{self, Page, props};

/// The Identity page: generate one, see the latest one this visit.
///
/// Identity keeps nothing (PRODUCT.md), so the page carries no props of
/// its own to start; the latest identity arrives as a flash message the
/// generate route leaves for the redirect. The form posts to the same
/// `/api/identity/generate` the Interface answers, which is the parity
/// the design asks for.
pub async fn show() -> Page {
    inertia::render("Identity/Index", props! {})
}
