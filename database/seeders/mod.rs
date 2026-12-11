use laravel::db::seeder;

/// The Owner is created by `qgateway init` with a one-time Setup password,
/// never by a seeder with a known password.
#[seeder(default, without_events)]
pub async fn database() -> laravel::Result<()> {
    Ok(())
}
