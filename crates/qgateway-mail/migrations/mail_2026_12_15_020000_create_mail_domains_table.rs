use laravel::db::Transaction;

/// The Domains Mailbox has onboarded (GLOSSARY.md, Domain): the domains
/// the Owner owns, to which Cloudflare routes mail for any Address.
///
/// No Address is stored anywhere: Mailbox accepts mail for any Address at
/// an Enabled Domain, and a Program reads Email by the Address string it
/// kept (PRODUCT.md, "Keeping what a Program should keep").
///
/// The worker secret is kept as a SHA-256 hash and its last four
/// characters, never as the secret itself: it is shown once when saved
/// (DESIGN.md §7, Credentials). The Cloudflare Credential is sealed by
/// the application's vault and never lives here in the clear.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("mail_domains", |table| {
            table.id();
            table.string("domain").unique();
            table.boolean("enabled").default(true);
            table.text("worker_secret_hash");
            table.string("worker_secret_last4");
            table.string("cf_credential_last4").nullable();
            table.timestamps();
        })
        .await
}
