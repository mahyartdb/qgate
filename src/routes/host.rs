use laravel::prelude::*;

use crate::http::handlers::host_identity;

/// Routes that belong to the Host itself rather than to a Capability.
///
/// Registered with `routing.routes(..)`: no session, no CSRF, no prefix.
/// The Lifecycle commands call these from a raw socket, with no cookies
/// and no `Origin`.
pub fn routes(route: &mut Router) {
    route.get("/__qgateway", host_identity::show);
}
