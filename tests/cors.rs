use laravel::testing::prelude::*;

/// The Interface must not be readable by another website. `Cors::default()`
/// allows every origin on `api/*`; `src/config/cors.rs` turns that off.
/// These tests fail if someone restores the default.
#[laravel::test]
async fn no_website_may_read_an_api_answer(app: Application) {
    let response = app.get("/api/version").header("Origin", "https://evil.example").await;

    response.assert_ok();
    assert_eq!(
        response.header("access-control-allow-origin"),
        None,
        "a foreign origin must not be granted access"
    );
}

#[laravel::test]
async fn the_console_origin_is_not_granted_either(app: Application) {
    let response = app.get("/api/version").header("Origin", "http://localhost:8000").await;

    assert_eq!(
        response.header("access-control-allow-origin"),
        None,
        "CORS stays closed; the Console is same-origin and needs no CORS"
    );
}
