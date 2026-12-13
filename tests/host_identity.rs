use laravel::testing::prelude::*;

/// `GET /__qgateway` is how `qgateway status`, `qgateway stop` and a second
/// `qgateway start` tell a Qgateway Host from any other program holding
/// the port. It must carry Qgateway's own marker, which the framework's
/// `/up` route cannot, and must not be readable by a website.
#[laravel::test]
async fn the_host_identifies_itself(app: Application) {
    let response = app.get("/__qgateway").await;

    response.assert_ok();
    assert_eq!(
        response.header("x-qgateway-host"),
        Some("1"),
        "the identification route carries the marker the probe looks for"
    );
}

#[laravel::test]
async fn the_marker_is_not_on_the_framework_health_route(app: Application) {
    // This is the reason the route exists. If the framework ever marks
    // `/up` itself, this test should be changed on purpose, not deleted.
    let response = app.get("/up").await;

    response.assert_ok();
    assert_eq!(response.header("x-qgateway-host"), None);
}

#[laravel::test]
async fn a_website_cannot_read_the_identification_route(app: Application) {
    let response = app.get("/__qgateway").header("Origin", "https://evil.example").await;

    response.assert_ok();
    assert_eq!(
        response.header("access-control-allow-origin"),
        None,
        "no CORS allowance for a foreign origin"
    );
}

#[laravel::test]
async fn the_route_is_not_registered_twice_under_another_group(app: Application) {
    // `/__qgateway` answers only its own path. The API prefix must not
    // serve it too, or there would be two answers to keep in step.
    app.get("/api/__qgateway").await.assert_not_found();
}
