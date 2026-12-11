use laravel::config::database::{ConnectionConfig, Database};
use laravel::config::{self, Env};

#[config::section]
fn database(env: &Env) -> Database {
    let mut database = Database::from_env(env);

    database
        .add_connection(
            "sqlite",
            ConnectionConfig::new(env.get::<String>("DATABASE_URL").unwrap_or_default()),
        )
        .apply_env(env);

    database
}
