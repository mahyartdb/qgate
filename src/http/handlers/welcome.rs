use laravel::inertia::{self, Page, props};

pub async fn show() -> Page {
    inertia::render("Welcome", props! { qgateVersion => env!("CARGO_PKG_VERSION") })
}
