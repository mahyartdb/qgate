use laravel::prelude::*;
use serde_json::json;

pub fn routes(route: &mut Router) {
    route.get("/version", async || {
        Json(json!({ "qgateway": env!("CARGO_PKG_VERSION") }))
    });
}
