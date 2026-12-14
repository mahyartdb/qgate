use laravel::foundation::ApplicationBuilder;
use laravel::prelude::*;
use laravel::{Application, inertia, model};

use crate::http::middleware::{HandleInertiaRequests, guard};
use crate::models::User;
use crate::routes;

laravel::db::migrations!(fn migrations = "database/migrations");

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        // The Host boots locked (DESIGN.md §7): the vault holds no data
        // key until the Owner's Password is given in this process.
        .with_services(|services| {
            services.instance(crate::vault::Vault::locked());
        })
        .with_ticks(|ticks, _| {
            ticks
                .every(5_i64.seconds(), crate::experiments::supervisor_tick)
                .name("experiment-supervisor")
                .when(|host| host.is_server());
        })
        .with_migrations(migrations())
        .with_schema(laravel::db::schema!("database/schema"))
        .with_auth(|auth, _| {
            auth.session::<model::Users<User>>();
        })
        .with_routing(|routing, _| {
            routing
                .web(routes::web::routes)
                .api(routes::api::routes)
                .routes(routes::host::routes)
                .channels(routes::channels::routes)
                .health("/up");
        })
        .with_middleware(|middleware, _| {
            middleware.web(|web| {
                web.append(inertia::middleware(HandleInertiaRequests));
            });
            middleware.append(guard);
        })
}

pub fn create() -> Application {
    configure().create()
}
