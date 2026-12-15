use laravel::inertia::{self, Props, props};
use laravel::prelude::*;

use crate::models::User;

pub struct HandleInertiaRequests;

impl inertia::Middleware for HandleInertiaRequests {
    async fn share(&self, request: &Request) -> laravel::Result<Props> {
        // The Menu is built from these props on every page (DESIGN.md §2):
        // who is logged in, and the one flash message a handler left.
        // A guest gets `username: null`, and the Menu shows nothing in
        // their place.
        let user: Option<User> = request.user::<User>().await?;

        Ok(props! {
            name => laravel::config().app.name.clone(),
            status => request.session().ok().and_then(|session| session.get::<String>("status")),
            username => user.map(|user| user.username),
            // The Menu's Capability entries, from the one table
            // (DESIGN.md §2): the shell and the registry cannot disagree.
            capabilities => crate::capabilities::PAGES
                .iter()
                .map(|page| serde_json::json!({
                    "href": page.href,
                    "title": page.title,
                }))
                .collect::<Vec<_>>(),
        })
    }

    fn error_page(&self) -> Option<&str> {
        Some("Error")
    }
}
