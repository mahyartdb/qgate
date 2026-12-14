use laravel::auth::{Auth, Authenticatable};
use laravel::container::Inject;
use laravel::hash::Password;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::rate_limit::{self, Limit};
use laravel::validation::{InvalidInput, ValidRequest};

use crate::models::User;
use crate::vault::Vault;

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

/// Log the Owner in, open the vault, and return them to the page they
/// first asked for.
///
/// A login is two checks, in this order because the first is cheap and
/// the second is slow on purpose. The Password is checked against its
/// hash, which throws out a wrong guess in milliseconds. Only then is it
/// used to unwrap the data key, which costs one Argon2 derivation. A
/// login that passed the first and not the second is refused like a
/// wrong Password: a Session with the vault still shut is the half-state
/// the design forbids, where a person is logged in and nothing of theirs
/// can be read.
///
/// C8: a login refuses after a fixed number of failures, counted per
/// Username and address, and the counter clears on success. The failures
/// are counted, so a person mistyping twice is never locked out by a
/// bot's thousand attempts.
pub async fn login(auth: Auth<User>, vault: Inject<Vault>, login: ValidRequest<Login>) -> laravel::Result<Redirect> {
    let limit = Limit::per_minute(5);
    let key = format!("login:{}|{}", login.username, login.request().ip());

    rate_limit::check(&key, limit).await??;

    // The framework's own "wrong credentials" error, on the field the
    // form names. Both failures return it, so a person is never told
    // which of the two checks they passed.
    let not_matching = auth.attempt(&login.username, &login.password).await.err();

    let refused = match not_matching {
        Some(error) => error,
        None if vault.unlock(login.password.as_str().to_owned()).await? => {
            rate_limit::clear(&key).await?;
            return Ok(Redirect::intended(crate::http::handlers::home::show, ()));
        }
        None => {
            // The Password is the Owner's, and it does not open the
            // sealed key. Log the person out again: a Session is not to
            // be left half a login. Then refuse with the framework's own
            // "wrong credentials" error, in its own words on the same
            // field, so this failure looks exactly like a wrong Password.
            auth.logout().await?;
            InvalidInput::new()
                .with(<User as Authenticatable>::LOGIN_FIELD, WRONG_PASSWORD)
                .into()
        }
    };

    rate_limit::hit(&key, limit).await?;
    Err(refused)
}

/// The framework's wording for a failed login, so a vault that will not
/// open is reported no differently from a wrong Password.
const WRONG_PASSWORD: &str = "These credentials do not match our records.";

/// End the Owner's Session and send them to the login page.
pub async fn logout(auth: Auth<User>) -> laravel::Result<Redirect> {
    auth.logout().await?;

    Ok(Redirect::to("/login"))
}
