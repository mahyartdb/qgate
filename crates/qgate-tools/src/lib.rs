//! The composition root: one line per Tool and one per Service, and nothing
//! else. Adding a Tool or a Service is a crate, a workspace member line, and
//! one line here.

use qgate_core::{Service, Tool};

/// Every Tool in the build, in listing order.
pub fn tools() -> Vec<Tool> {
    Vec::new()
}

/// Every Service in the build, in listing order.
pub fn services() -> Vec<Service> {
    vec![qgate_service_ping::service()]
}
