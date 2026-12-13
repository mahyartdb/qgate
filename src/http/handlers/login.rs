use laravel::auth::Auth;
use laravel::hash::Password;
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

/// Log the Owner in.
///
/// C8: a login refuses after a fixed number of failures, counted per
/// Username and address, and the counter clears on success. The failures
/// are counted, so a person mistyping twice is never locked out by a
/// bot's thousand attempts.
pub async fn login(auth: Auth<User>, login: ValidRequest<Login>) -> laravel::Result<()> {
    let limit = Limit::per_minute(5);
    let key = format!("login:{}|{}", login.username, login.request().ip());

    rate_limit::check(&key, limit).await??;

    if let Err(error) = auth.attempt(&login.username, &login.password).await {
        rate_limit::hit(&key, limit).await?;
        return Err(error);
    }

    rate_limit::clear(&key).await?;

    Ok(())
}
