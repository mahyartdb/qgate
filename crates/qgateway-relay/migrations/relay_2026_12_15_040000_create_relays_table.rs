use laravel::db::Transaction;

/// The Relays the Owner deployed to their hosting accounts
/// (GLOSSARY.md, Relay).
///
/// A Relay is a program Relays deploys; it forwards a request that names
/// its target in headers, if the target is on its Allowlist. The Relay
/// secret is kept only as its SHA-256 hash and its last four characters,
/// never as the secret itself: it is shown once at deploy (DESIGN.md §7,
/// Credentials). The platform Credential is sealed by the application's
/// vault and never lives here in the clear; only its last four
/// characters are kept for the page.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("relays", |table| {
            table.id();
            table.string("name").unique();
            table.string("platform");
            table.text("endpoint_url");
            table.text("allowlist_json");
            table.text("secret_hash");
            table.string("secret_last4");
            table.string("platform_credential_last4").nullable();
            table.boolean("enabled").default(true);
            table.string("deployed_at");
            table.timestamps();
        })
        .await
}
