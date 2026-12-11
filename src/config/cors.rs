use laravel::config;
use laravel::config::cors::{Allowed, Cors};

/// No website may read Qgateway's answers.
///
/// `Cors::default()` allows every origin on `api/*`, so this section exists
/// to turn that off rather than to configure it. The Guard (DESIGN.md §4)
/// refuses any foreign `Origin` before a handler runs; CORS stays closed so
/// a misconfigured Guard cannot leak a readable response.
#[config::section]
fn cors() -> Cors {
    Cors {
        paths: Vec::new(),
        origins: Allowed::only(Vec::<&str>::new()),
        ..Cors::default()
    }
}
