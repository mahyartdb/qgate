use laravel::auth::Auth;
use laravel::container::Inject;
use laravel::hash::Password;
use laravel::http::Redirect;
use laravel::validation::{InvalidInput, ValidRequest};

use crate::models::User;
use crate::vault::Vault;

/// The shortest Password accepted when changing the Owner's Password.
pub const MIN_PASSWORD_LEN: usize = 8;

/// The framework's wording for a wrong Password, matching login so neither
/// check reveals more than the other.
const WRONG_PASSWORD: &str = "These credentials do not match our records.";

/// Browser form payload for changing the Owner's Password.
#[laravel::input]
#[validate(anyone)]
pub struct ChangePassword {
    current_password: Password,
    new_password: Password,
    new_password_confirmation: Password,
}

/// Change the Owner's Password from the browser (`POST /settings/password`).
///
/// 1. Validates `new_password` is at least 8 bytes and matches confirmation
///    (422 `InvalidInput` otherwise).
/// 2. Re-wraps the existing data key with `vault.rewrap(...)` so every sealed
///    Credential stays readable; a wrong `current_password` returns 422
///    `InvalidInput` on `current_password` without changing anything.
/// 3. Updates `users.password` and invalidates all other Sessions via
///    `Auth::update_password`, which hashes with `laravel::hash::make`,
///    updates the `users` row, rotates the current Session's password
///    fingerprint, and destroys other stored sessions.
/// 4. Flashes `"Password updated."` and redirects to `/settings`.
pub async fn update(
    auth: Auth<User>,
    vault: Inject<Vault>,
    input: ValidRequest<ChangePassword>,
) -> laravel::Result<Redirect> {
    let (input, request) = input.into_parts();

    if input.new_password.as_str().len() < MIN_PASSWORD_LEN {
        return Err(InvalidInput::new()
            .with(
                "new_password",
                format!("The new password must be at least {MIN_PASSWORD_LEN} characters."),
            )
            .into());
    }

    if input.new_password.as_str() != input.new_password_confirmation.as_str() {
        return Err(InvalidInput::new()
            .with("new_password_confirmation", "The password confirmation does not match.")
            .into());
    }

    let rewrapped = vault
        .rewrap(
            input.current_password.as_str().to_owned(),
            input.new_password.as_str().to_owned(),
        )
        .await?;

    if !rewrapped {
        return Err(InvalidInput::new().with("current_password", WRONG_PASSWORD).into());
    }

    auth.update_password(&input.new_password).await?;

    request.session()?.flash("status", "Password updated.");
    Ok(Redirect::to("/settings"))
}
