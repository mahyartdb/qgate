use laravel::container::Inject;
use laravel::http::{IntoResponse, Next, Redirect, Request, Response};

use crate::vault::Vault;

/// The lock on the Owner's pages: logged in is not enough, the vault
/// must be open in this process.
///
/// Attach it after `Authenticate`, in the same group. The framework runs
/// middleware in the order they are listed, so a guest is turned away by
/// `Authenticate` first, exactly as before, and this only ever sees a
/// logged-in Owner. It asks one question and turns away an Owner whose
/// vault is shut, back to the login page to give the Password again.
///
/// This is the piece that makes a restart a lock. A Session says who the
/// person is. The unwrapped data key lives only in the memory of the
/// Host that unwrapped it, and that Host is gone. So a Session the
/// framework restores after a restart, however valid, opens no page
/// until the Password has been given to the new process.
///
/// A locked Owner is not a rejected guest, so this is a plain redirect
/// and not the framework's "unauthenticated" error: that one carries the
/// guest's handling, and the Owner's Session is left as it is.
#[laravel::http::middleware]
pub async fn unlocked(vault: Inject<Vault>, request: Request, next: Next) -> laravel::Result<Response> {
    if vault.is_open() {
        return Ok(next.run(request).await);
    }

    Ok(Redirect::to("/login").into_response())
}
