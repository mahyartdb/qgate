use laravel::inertia::{self, Page, props};

/// The home page: the first page a logged-in Owner sees.
///
/// Marked so the framework knows where to send an Owner who opens the
/// login page, and so a login with no stored destination lands here.
#[laravel::auth::page(home)]
pub async fn show() -> Page {
    inertia::render("Welcome", props! { qgateVersion => env!("CARGO_PKG_VERSION") })
}
