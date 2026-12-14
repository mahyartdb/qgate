use laravel::auth::Auth;
use laravel::hash::Password;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::rate_limit::{self, Limit};
use laravel::validation::ValidRequest;

use crate::models::User;

/// A Console login: the Username and the Password.
///
/// The field is named `username` because that is the field `User` marks
/// `#[auth(username)]`, so a wrong password lands its error there.
#[laravel::input]
#[validate(anyone)]
pub struct Login {
    #[validate(required)]
    username: String,
    #[validate(required)]
    password: Password,
}

/// The login page: the one page a locked Host and a guest both serve.
#[laravel::auth::page(login)]
pub async fn show_login() -> Page {
    inertia::render("Login", props! {})
}

/// Log the Owner in, and return them to the page they first asked for.
///
/// C8: a login refuses after a fixed number of failures, counted per
/// Username and address, and the counter clears on success. The failures
/// are counted, so a person mistyping twice is never locked out by a
/// bot's thousand attempts.
pub async fn login(auth: Auth<User>, login: ValidRequest<Login>) -> laravel::Result<Redirect> {
    let limit = Limit::per_minute(5);
    let key = format!("login:{}|{}", login.username, login.request().ip());

    rate_limit::check(&key, limit).await??;

    if let Err(error) = auth.attempt(&login.username, &login.password).await {
        rate_limit::hit(&key, limit).await?;
        return Err(error);
    }

    rate_limit::clear(&key).await?;

    Ok(Redirect::intended(crate::http::handlers::home::show, ()))
}

/// End the Owner's Session and send them to the login page.
pub async fn logout(auth: Auth<User>) -> laravel::Result<Redirect> {
    auth.logout().await?;

    Ok(Redirect::to("/login"))
}
