use laravel::testing::prelude::*;
use serde_json::json;

#[laravel::test]
async fn the_api_reports_qgateways_version(app: Application) {
    app.get("/api/version")
        .await
        .assert_ok()
        .assert_json(json!({ "qgateway": env!("CARGO_PKG_VERSION") }));
}
